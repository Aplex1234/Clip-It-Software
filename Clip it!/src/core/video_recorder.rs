//! Built-in rolling screen video recorder and MP4 clip muxer (Pure Rust + Win32).
//!
//! Captures the selected monitor via DXGI Desktop Duplication (`IDXGIOutputDuplication`),
//! converts BGRA -> NV12 and scales on the GPU via `ID3D11VideoProcessor` (with CPU fallback),
//! continuously encodes to H.264 via Windows Media Foundation (preferring hardware NVENC/AMF/QSV
//! with automatic software fallback), and keeps compressed GOP packets in a rolling RAM buffer.
//!
//! When a clip triggers, keyframe-aligned H.264 packets and the matching mixed stereo PCM slice
//! from `AudioRecorder` are muxed directly into `.mp4` (H.264 passthrough + AAC audio) via
//! `IMFSinkWriter` with zero external binaries.

use std::collections::VecDeque;
use std::fs;
use std::ops::Range;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use chrono::Local;
mod cursor;
pub(crate) mod hdr;
pub(crate) mod manual;
mod pixel_check;
pub(crate) mod spill;

use parking_lot::Mutex;

use windows::core::{Interface, GUID, HRESULT, HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED, HANDLE, HMODULE, HWND, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
    ID3D11VideoContext, ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorInputView,
    ID3D11VideoProcessorOutputView, D3D11_BIND_RENDER_TARGET, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_STAGING, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
    D3D11_VPIV_DIMENSION_TEXTURE2D, D3D11_VPOV_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput1, IDXGIOutput5,
    IDXGIOutputDuplication, IDXGIResource, DXGI_ERROR_ACCESS_DENIED, DXGI_ERROR_ACCESS_LOST,
    DXGI_ERROR_INVALID_CALL, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Media::MediaFoundation::{
    eAVEncCommonRateControlMode_UnconstrainedVBR, eAVEncH264VProfile_Main,
    eAVEncH265VProfile_Main_420_8, CODECAPI_AVEncCommonLowLatency, CODECAPI_AVEncCommonMeanBitRate,
    CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVDefaultBPictureCount,
    CODECAPI_AVEncMPVGOPSize, CODECAPI_AVEncVideoForceKeyFrame, ICodecAPI, IMFActivate,
    IMFAttributes, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaEventGenerator, IMFMediaType,
    IMFSample, IMFShutdown, IMFSinkWriter, IMFSourceReader, IMFTransform, METransformHaveOutput,
    METransformNeedInput, MFAudioFormat_AAC, MFAudioFormat_PCM, MFCreateAttributes,
    MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer, MFCreateMediaType, MFCreateMemoryBuffer,
    MFCreateSample, MFCreateSinkWriterFromURL, MFCreateSourceReaderFromURL, MFMediaType_Audio,
    MFMediaType_Video, MFSampleExtension_CleanPoint, MFStartup, MFTEnumEx,
    MFTranscodeContainerType_MPEG4, MFVideoFormat_AV1, MFVideoFormat_H264, MFVideoFormat_HEVC,
    MFVideoFormat_NV12, MFVideoFormat_RGB32, MFVideoInterlace_Progressive, MFSTARTUP_NOSOCKET,
    MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_COMMAND_FLUSH,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_OF_STREAM,
    MFT_MESSAGE_NOTIFY_END_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
    MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    MFT_REGISTER_TYPE_INFO, MF_EVENT_FLAG_NO_WAIT, MF_E_NOTACCEPTING, MF_E_NO_EVENTS_AVAILABLE,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
    MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, MF_MT_AAC_PAYLOAD_TYPE,
    MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
    MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_MPEG_SEQUENCE_HEADER, MF_MT_PIXEL_ASPECT_RATIO,
    MF_MT_SUBTYPE, MF_MT_USER_DATA, MF_PD_DURATION, MF_READWRITE_DISABLE_CONVERTERS,
    MF_SA_D3D11_AWARE, MF_SINK_WRITER_DISABLE_THROTTLING, MF_SINK_WRITER_STATISTICS,
    MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_SOURCE_READER_MEDIASOURCE, MF_TRANSCODE_CONTAINERTYPE, MF_TRANSFORM_ASYNC,
    MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{
    CreateWaitableTimerExW, SetWaitableTimer, WaitForSingleObject,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, INFINITE, TIMER_ALL_ACCESS,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorInfo, GetForegroundWindow, GetWindowLongW, GetWindowPlacement, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, SetWindowPlacement, SetWindowPos, CURSORINFO,
    CURSOR_SHOWING, GWL_STYLE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
    SWP_NOZORDER, WINDOWPLACEMENT, WPF_ASYNCWINDOWPLACEMENT, WS_CAPTION, WS_POPUP,
};

use super::config::{self, Settings};
use super::recorder::{self, AudioRecorder, CHANNELS, SR};
use super::winutil::{self, sleep_interruptible};

pub const VIDEO_BUFFER_MARGIN: f64 = 3.0;
pub const VIDEO_MAX_BUFFER_SECONDS: f64 = config::MAX_LOOKBACK_SECS as f64 + VIDEO_BUFFER_MARGIN;
const SAVE_QUEUE_BYTES: u32 = 16 * 1024 * 1024;
pub const VIDEO_HARD_MAX_BUFFER_SECONDS: f64 = 600.0;
pub const VIDEO_MAX_RAM_BYTES: usize = 2 * 1024 * 1024 * 1024; // Ceiling only, no upfront allocation.

const HNS_PER_SEC: f64 = 10_000_000.0;

static MF_INIT: Once = Once::new();

fn ensure_mf_started() {
    MF_INIT.call_once(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) {
            log::warn!("MFStartup failed: {e}");
        }
    });
}

struct ComMtaGuard {
    should_uninit: bool,
}

impl Drop for ComMtaGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn com_init_mta() -> ComMtaGuard {
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    // CoUninitialize must be called iff CoInitializeEx returned S_OK or S_FALSE.
    ComMtaGuard {
        should_uninit: hr.is_ok(),
    }
}

fn pack_u64(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

fn unpack_u64(val: u64) -> (u32, u32) {
    ((val >> 32) as u32, (val & 0xFFFF_FFFF) as u32)
}

/// Compute an even-dimensioned H.264 output resolution preserving aspect ratio.
pub fn compute_output_size(src_w: u32, src_h: u32, preset: &str) -> (u32, u32) {
    let max_h = match preset {
        "360p" => Some(360u32),
        "480p" => Some(480u32),
        "720p" => Some(720u32),
        "1080p" => Some(1080u32),
        "1440p" => Some(1440u32),
        "2160p" => Some(2160u32),
        _ => None, // "native"
    };
    let (mut w, mut h) = match max_h {
        Some(limit) if src_h > limit && src_h > 0 => {
            let scaled_w = ((src_w as f64) * (limit as f64) / (src_h as f64)).round() as u32;
            (scaled_w, limit)
        }
        _ => (src_w, src_h),
    };
    w = (w & !1).max(16);
    h = (h & !1).max(16);
    (w, h)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
}

impl VideoCodec {
    pub fn from_setting(s: &str) -> Self {
        match s {
            "av1" => Self::Av1,
            "hevc" => Self::Hevc,
            _ => Self::H264,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Hevc => "hevc",
            Self::Av1 => "av1",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::Hevc => "HEVC",
            Self::Av1 => "AV1",
        }
    }

    fn mf_subtype(self) -> GUID {
        match self {
            Self::H264 => MFVideoFormat_H264,
            Self::Hevc => MFVideoFormat_HEVC,
            Self::Av1 => MFVideoFormat_AV1,
        }
    }

    /// Scale target bitrate so HEVC (~35% smaller) and AV1 (~45% smaller) match
    /// H.264 visual quality at smaller file sizes.
    pub fn effective_bitrate_bps(self, base_mbps: u32) -> u32 {
        let base = (base_mbps.clamp(2, 30) as f64) * 1_000_000.0;
        let scaled = match self {
            Self::H264 => base,
            Self::Hevc => base * 0.65,
            Self::Av1 => base * 0.55,
        };
        (scaled.round() as u32).max(1_000_000)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SupportedVideoFormats {
    pub av1: bool,
    pub hevc: bool,
}

static SUPPORTED_VIDEO_FORMATS: OnceLock<SupportedVideoFormats> = OnceLock::new();

/// Probe once whether this PC's GPU exposes working hardware AV1 / HEVC video encoders.
/// Always executes Media Foundation probing on a dedicated MTA thread so callers on the
/// STA UI thread never conflict with `OleInitialize`.
pub fn supported_video_formats() -> SupportedVideoFormats {
    *SUPPORTED_VIDEO_FORMATS.get_or_init(|| {
        std::thread::Builder::new()
            .name("video-format-probe-sync".to_string())
            .spawn(|| {
                let _com = com_init_mta();
                ensure_mf_started();
                let av1 = probe_hardware_codec(VideoCodec::Av1);
                let hevc = probe_hardware_codec(VideoCodec::Hevc);
                log::info!(
                    "Hardware video formats detected: H.264=true, AV1={}, HEVC={}",
                    av1,
                    hevc
                );
                SupportedVideoFormats { av1, hevc }
            })
            .ok()
            .and_then(|h| h.join().ok())
            .unwrap_or_default()
    })
}

/// Kick off hardware format detection in the background so Settings opens instantly.
pub fn prewarm_supported_video_formats() {
    if SUPPORTED_VIDEO_FORMATS.get().is_none() {
        let _ = std::thread::Builder::new()
            .name("video-format-probe".to_string())
            .spawn(|| {
                let _ = supported_video_formats();
            });
    }
}

fn probe_hardware_codec(codec: VideoCodec) -> bool {
    let out_info = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: codec.mf_subtype(),
    };
    let flags = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER;
    let mut activates_ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    let enum_res = unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            flags,
            None,
            Some(&out_info),
            &mut activates_ptr,
            &mut count,
        )
    };
    if enum_res.is_err() || activates_ptr.is_null() || count == 0 {
        return false;
    }

    let mut activates = Vec::new();
    unsafe {
        for i in 0..(count as usize) {
            if let Some(a) = std::ptr::read(activates_ptr.add(i)) {
                activates.push(a);
            }
        }
        CoTaskMemFree(Some(activates_ptr as *const _));
    }

    let bitrate = codec.effective_bitrate_bps(8);
    for act in activates {
        let Ok(mft) = (unsafe { act.ActivateObject::<IMFTransform>() }) else {
            continue;
        };
        let works = (|| -> bool {
            if let Ok(attrs) = unsafe { mft.GetAttributes() } {
                if unsafe { attrs.GetUINT32(&MF_TRANSFORM_ASYNC) }.unwrap_or(0) != 0 {
                    let _ = unsafe { attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1) };
                }
            }
            let out_ok = make_video_media_type(codec, 1280, 720, 30, bitrate, None, None, true)
                .ok()
                .is_some_and(|mt| unsafe { mft.SetOutputType(0, &mt, 0) }.is_ok())
                || make_video_media_type(codec, 1280, 720, 30, bitrate, None, None, false)
                    .ok()
                    .is_some_and(|mt| unsafe { mft.SetOutputType(0, &mt, 0) }.is_ok());
            if !out_ok {
                return false;
            }
            make_nv12_media_type(1280, 720, 30)
                .ok()
                .is_some_and(|mt| unsafe { mft.SetInputType(0, &mt, 0) }.is_ok())
        })();
        shutdown_mft(&mft, &act, false);
        if works {
            return true;
        }
    }
    false
}

/// Inspect an Annex-B H.264 access unit for IDR keyframe and extract SPS/PPS NAL units if present.
pub fn parse_annex_b_nals(data: &[u8]) -> (bool, Option<Vec<u8>>) {
    let mut is_idr = false;
    let mut sps: Option<&[u8]> = None;
    let mut pps: Option<&[u8]> = None;

    let starts = annex_b_nal_starts(data);
    let len = data.len();

    for idx in 0..starts.len() {
        let (sc_pos, payload_pos) = starts[idx];
        let end_pos = if idx + 1 < starts.len() {
            starts[idx + 1].0
        } else {
            len
        };
        if payload_pos >= end_pos {
            continue;
        }
        let nal_type = data[payload_pos] & 0x1F;
        match nal_type {
            5 => is_idr = true,
            7 => sps = Some(&data[sc_pos..end_pos]),
            8 => pps = Some(&data[sc_pos..end_pos]),
            _ => {}
        }
    }

    let sps_pps = match (sps, pps) {
        (Some(s), Some(p)) => {
            let mut combined = Vec::with_capacity(s.len() + p.len());
            combined.extend_from_slice(s);
            combined.extend_from_slice(p);
            Some(combined)
        }
        _ => None,
    };

    (is_idr, sps_pps)
}

/// Inspect an Annex-B HEVC access unit for IRAP keyframe and VPS/SPS/PPS headers.
pub fn parse_hevc_annex_b_nals(data: &[u8]) -> (bool, Option<Vec<u8>>) {
    let mut is_irap = false;
    let mut vps: Option<&[u8]> = None;
    let mut sps: Option<&[u8]> = None;
    let mut pps: Option<&[u8]> = None;

    let starts = annex_b_nal_starts(data);
    let len = data.len();

    for idx in 0..starts.len() {
        let (sc_pos, payload_pos) = starts[idx];
        let end_pos = if idx + 1 < starts.len() {
            starts[idx + 1].0
        } else {
            len
        };
        if payload_pos >= end_pos {
            continue;
        }
        let nal_type = (data[payload_pos] >> 1) & 0x3F;
        match nal_type {
            19..=21 => is_irap = true, // IDR_W_RADL, IDR_N_LP, CRA_NUT
            32 => vps = Some(&data[sc_pos..end_pos]),
            33 => sps = Some(&data[sc_pos..end_pos]),
            34 => pps = Some(&data[sc_pos..end_pos]),
            _ => {}
        }
    }

    let headers = match (sps, pps) {
        (Some(s), Some(p)) => {
            let v_len = vps.map_or(0, |v| v.len());
            let mut combined = Vec::with_capacity(v_len + s.len() + p.len());
            if let Some(v) = vps {
                combined.extend_from_slice(v);
            }
            combined.extend_from_slice(s);
            combined.extend_from_slice(p);
            Some(combined)
        }
        _ => None,
    };

    (is_irap, headers)
}

/// Inspect an AV1 OBU temporal unit for an OBU_SEQUENCE_HEADER (which accompanies keyframes).
pub fn parse_av1_obu_keyframe(data: &[u8]) -> bool {
    let mut pos = 0usize;
    let len = data.len();
    while pos < len {
        let header = data[pos];
        pos += 1;
        let obu_type = (header >> 3) & 0x0F;
        let has_ext = (header & 0x04) != 0;
        let has_size = (header & 0x02) != 0;
        if obu_type == 1 {
            return true; // OBU_SEQUENCE_HEADER
        }
        if has_ext {
            if pos >= len {
                break;
            }
            pos += 1;
        }
        if !has_size {
            break;
        }
        let mut obu_size: usize = 0;
        let mut shift = 0u32;
        let mut valid_leb = false;
        while pos < len && shift < 56 {
            let byte = data[pos];
            pos += 1;
            obu_size |= ((byte & 0x7F) as usize) << shift;
            if (byte & 0x80) == 0 {
                valid_leb = true;
                break;
            }
            shift += 7;
        }
        if !valid_leb {
            break;
        }
        pos = pos.saturating_add(obu_size);
    }
    false
}

fn annex_b_nal_starts(data: &[u8]) -> Vec<(usize, usize)> {
    let mut i = 0usize;
    let len = data.len();
    let mut starts = Vec::new();
    while i + 3 <= len {
        if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                starts.push((i, i + 3));
                i += 3;
                continue;
            } else if i + 3 < len && data[i + 2] == 0 && data[i + 3] == 1 {
                starts.push((i, i + 4));
                i += 4;
                continue;
            }
        }
        i += 1;
    }
    starts
}

fn inspect_encoded_packet(codec: VideoCodec, data: &[u8]) -> (bool, Option<Vec<u8>>) {
    match codec {
        VideoCodec::H264 => parse_annex_b_nals(data),
        VideoCodec::Hevc => parse_hevc_annex_b_nals(data),
        VideoCodec::Av1 => (parse_av1_obu_keyframe(data), None),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoCaptureConfig {
    pub monitor: usize,
    pub resolution: String,
    pub fps: u32,
    pub bitrate_mbps: u32,
    pub format: VideoCodec,
    pub capture_cursor: bool,
    pub skip_unchanged_frames: bool,
    pub keep_secs: u32,
    pub ignored_block_exes: Vec<String>,
    display_id: String,
}

impl VideoCaptureConfig {
    pub fn from_settings(s: &Settings) -> Self {
        let keep_secs = config::required_buffer_secs(s)
            .ceil()
            .clamp(5.0, config::MAX_LOOKBACK_SECS as f64) as u32;
        Self {
            display_id: s.video_display_id.clone(),
            monitor: s.video_monitor.max(1),
            resolution: s.video_resolution.clone(),
            fps: config::snap_video_fps(s.video_fps as u64),
            bitrate_mbps: s.video_bitrate_mbps.clamp(2, 30),
            format: VideoCodec::from_setting(&s.video_format),
            capture_cursor: s.video_capture_cursor,
            skip_unchanged_frames: s.skip_unchanged_frames,
            keep_secs,
            ignored_block_exes: s.ignored_block_exes(),
        }
    }

    fn capture_shape_differs(&self, other: &Self) -> bool {
        self.monitor != other.monitor
            || self.display_id != other.display_id
            || self.resolution != other.resolution
            || self.fps != other.fps
            || self.bitrate_mbps != other.bitrate_mbps
            || self.format != other.format
    }
}

fn skipped_deadlines(lag: Duration, period: Duration) -> u64 {
    lag.as_nanos().div_ceil(period.as_nanos()) as u64
}

#[test]
fn counts_only_skipped_capture_deadlines() {
    let period = Duration::from_millis(10);
    assert_eq!(skipped_deadlines(Duration::ZERO, period), 0);
    assert_eq!(skipped_deadlines(period * 4, period), 4);
    assert_eq!(skipped_deadlines(Duration::from_millis(41), period), 5);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureBlock {
    pub app: Option<winutil::ProtectedApp>,
    pub reason: String,
}

#[derive(Debug, Clone, Default)]
pub struct VideoStatus {
    #[cfg(test)]
    inject_loss: bool,
    #[cfg(test)]
    reconnections: u32,
    #[cfg(test)]
    fresh_frames: u64,
    #[cfg(test)]
    overwritten_frames: u64,
    #[cfg(test)]
    simulate_no_output: bool,
    pub active: bool,
    pub encoder_name: String,
    pub hardware: bool,
    pub gpu_conversion: bool,
    pub direct_input: bool,
    pub fallback: String,
    pub output_fps: Option<f64>,
    pub missed_frames: u64,
    pub skipped_static: u64,
    pub restarts: u32,
    check_output: bool,
    pub last_restart: Option<String>,
    pub last_output: Option<Instant>,
    pub stream_started: Option<Instant>,
    pub stream_codec: Option<&'static str>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub error: Option<String>,
    pub blocked: Option<CaptureBlock>,
}

impl VideoStatus {
    fn restarting(&mut self, reason: String) {
        self.active = false;
        self.restarts += 1;
        self.last_restart = Some(reason);
    }

    pub(super) fn observations(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if !self.active {
            return lines;
        }
        if !self.hardware {
            lines.push("  Note: software encoding is using the CPU.".into());
        }
        if !self.gpu_conversion {
            lines.push("  Note: video color conversion is using the CPU.".into());
        }
        if self
            .last_output
            .or(self.stream_started)
            .is_some_and(|t| t.elapsed().as_secs() >= 5)
        {
            lines.push("  Warning: no recent encoder output for at least 5 seconds.".into());
        } else if self.skipped_static > 0 {
            lines.push(format!(
                "  Skipped {} unchanged frames in the last sample.",
                self.skipped_static
            ));
        } else if self.output_fps.is_some_and(|f| f < self.fps as f64 * 0.9) {
            lines.push("  Note: recent encoder output was below 90% of target.".into());
        }
        lines
    }

    pub(super) fn report(&self, codec: &str) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(error) = &self.error {
            lines.push(format!("  Error: {error}"));
        }
        if let Some(reason) = &self.last_restart {
            lines.push(format!(
                "  Capture restarts: {} | last: {reason}",
                self.restarts
            ));
        }
        if self.encoder_name.is_empty() {
            lines.push("  No active encoder".into());
            return lines;
        }
        let codec = self.stream_codec.unwrap_or(codec);
        let stream = if self.active { "Active" } else { "Last stream" };
        lines.push(format!(
            "  {stream}: {}x{}, {codec}, target {} fps",
            self.width, self.height, self.fps
        ));
        let rate = self
            .output_fps
            .map(|f| format!("{f:.1} fps"))
            .unwrap_or_else(|| "no sample yet".into());
        lines.push(format!(
            "  Encoded (last ~2 s): {rate} | skipped capture frames this stream: {}",
            self.missed_frames
        ));
        lines.push(format!(
            "  Encoder: {} | color conversion: {} | input: {}",
            self.encoder_name,
            if self.gpu_conversion { "GPU" } else { "CPU" },
            if self.direct_input {
                "D3D11"
            } else {
                "system memory"
            }
        ));
        if !self.fallback.is_empty() {
            lines.push(format!("  Fallback: {}", self.fallback));
        }
        lines
    }
}

#[test]
fn video_report_distinguishes_warmup_slow_output_and_stopped_capture() {
    let mut st = VideoStatus {
        active: true,
        hardware: true,
        gpu_conversion: true,
        encoder_name: "Test".into(),
        fps: 60,
        ..Default::default()
    };
    assert!(st.observations().is_empty());
    st.output_fps = Some(30.0);
    st.missed_frames = 14;
    assert!(st.observations().join(" ").contains("below 90%"));
    assert!(st
        .report("H264")
        .join(" ")
        .contains("30.0 fps | skipped capture frames this stream: 14"));
    st.restarting("DXGI desktop duplication access lost".into());
    assert!(st.observations().is_empty());
    assert!(st
        .report("H264")
        .join(" ")
        .contains("Capture restarts: 1 | last: DXGI"));
}

#[derive(Debug, Clone, Default)]
pub struct VideoDiagnostics {
    pub status: VideoStatus,
    pub codec: &'static str,
    pub buffered_secs: f64,
    pub buffer_mb: f64,
    /// How much of `buffer_mb` is on the drive.
    pub drive_mb: f64,
    pub buffered_packets: usize,
    pub buffered_keyframes: usize,
}

#[derive(Debug, Clone)]
struct EncodedPacket {
    pts_secs: f64,
    duration_secs: f64,
    is_keyframe: bool,
    gen: u64,
    data: spill::PacketData,
}

#[derive(Debug, Clone)]
struct StreamMeta {
    gen: u64,
    codec: VideoCodec,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u32,
    sps_pps: Vec<u8>,
    user_data: Vec<u8>,
}

#[derive(Default)]
struct VideoRingBuffer {
    packets: VecDeque<EncodedPacket>,
    /// Sequence number of `packets[0]`; `packets[i]` has sequence `head_seq + i`.
    head_seq: u64,
    /// Sequence numbers of keyframes currently in `packets` (strictly ascending).
    keyframe_seqs: VecDeque<u64>,
    total_bytes: usize,
    meta: Option<StreamMeta>,
    next_gen: u64,
    request_key: bool,
    game_feed: Option<manual::GameFeed>,
    manual_since: Option<f64>,
    retain_since: Option<f64>,
    /// Set when long buffers may use the drive.
    spill_folder: Option<std::path::PathBuf>,
    spill: Option<spill::Spill>,
    spill_failed: bool,
    drive_bytes: usize,
}

impl VideoRingBuffer {
    fn pop_front_packets(&mut self, count: usize) {
        let mut popped = 0usize;
        for _ in 0..count {
            if let Some(old) = self.packets.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(old.data.len());
                if old.data.on_drive() {
                    self.drive_bytes = self.drive_bytes.saturating_sub(old.data.len());
                }
                popped += 1;
            } else {
                break;
            }
        }
        self.head_seq += popped as u64;
        while self
            .keyframe_seqs
            .front()
            .is_some_and(|&seq| seq < self.head_seq)
        {
            self.keyframe_seqs.pop_front();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn start_stream(
        &mut self,
        codec: VideoCodec,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        sps_pps: Vec<u8>,
        user_data: Vec<u8>,
    ) -> u64 {
        self.next_gen += 1;
        let gen = self.next_gen;
        self.packets.clear();
        self.keyframe_seqs.clear();
        self.head_seq = 0;
        self.total_bytes = 0;
        self.reset_spill();
        self.meta = Some(StreamMeta {
            gen,
            codec,
            width,
            height,
            fps,
            bitrate_bps,
            sps_pps,
            user_data,
        });
        gen
    }

    fn update_sps_pps(&mut self, gen: u64, sps_pps: Vec<u8>) {
        if let Some(m) = self.meta.as_mut() {
            if m.gen == gen && !sps_pps.is_empty() {
                m.sps_pps = sps_pps;
            }
        }
    }

    fn update_user_data(&mut self, gen: u64, user_data: Vec<u8>) {
        if let Some(m) = self.meta.as_mut() {
            if m.gen == gen && !user_data.is_empty() {
                m.user_data = user_data;
            }
        }
    }

    fn push(&mut self, pkt: EncodedPacket, keep_secs: f64) {
        if let (Some(feed), Some(meta)) = (&mut self.game_feed, &self.meta) {
            feed.forward(meta, &pkt);
        }
        let seq = self.head_seq + self.packets.len() as u64;
        if pkt.is_keyframe {
            self.keyframe_seqs.push_back(seq);
        }
        self.total_bytes += pkt.data.len();
        let mut cutoff = pkt.pts_secs - keep_secs;
        for pin in self.retain_since.into_iter().chain(self.manual_since) {
            let min_cutoff = pkt.pts_secs - VIDEO_HARD_MAX_BUFFER_SECONDS.max(keep_secs);
            cutoff = cutoff.min(pin.max(min_cutoff));
        }
        let new_gop = pkt.is_keyframe;
        self.packets.push_back(pkt);

        // Evict oldest GOPs beyond cutoff while preserving the leading keyframe
        // so the buffer always remains decodable from its earliest timestamp.
        while self.packets.len() > 2 {
            // Find the earliest keyframe after index 0 in O(1) via keyframe_seqs;
            // if it's still <= cutoff, we can safely drop everything before it.
            let second_kf = self
                .keyframe_seqs
                .iter()
                .copied()
                .find(|&s| s > self.head_seq)
                .map(|s| {
                    let idx = (s - self.head_seq) as usize;
                    (idx, self.packets[idx].pts_secs)
                });

            if let Some((idx, kf_pts)) = second_kf {
                if kf_pts <= cutoff || self.total_bytes > VIDEO_MAX_RAM_BYTES {
                    self.pop_front_packets(idx);
                    continue;
                }
            }
            // Hard RAM cap fallback if somehow there are no keyframes
            if self.total_bytes > VIDEO_MAX_RAM_BYTES {
                self.pop_front_packets(1);
                continue;
            }
            break;
        }
        self.spill_older(keep_secs, new_gop);
    }

    fn clear(&mut self) {
        self.packets.clear();
        self.keyframe_seqs.clear();
        self.head_seq = 0;
        self.total_bytes = 0;
        self.reset_spill();
    }

    fn needs_recovery(&self, now: f64) -> bool {
        // A held picture still advances the tail. Silence and low frame
        // rates are healthy as long as the clip remains decodable.
        self.keyframe_seqs.is_empty()
            || self
                .packets
                .back()
                .is_none_or(|p| now - (p.pts_secs + p.duration_secs) >= 10.0)
    }

    fn buffered_seconds(&self, now_secs: f64) -> f64 {
        self.buffered_range(f64::NEG_INFINITY..now_secs)
            .map_or(0.0, |range| range.end - range.start)
    }

    fn buffered_range(&self, window: Range<f64>) -> Option<Range<f64>> {
        let first_idx = (*self.keyframe_seqs.front()? - self.head_seq) as usize;
        let first = self.packets.get(first_idx)?;
        let last = self.packets.back()?;
        let start = first.pts_secs.max(window.start);
        let end = (last.pts_secs + last.duration_secs).min(window.end);
        (start < end).then_some(start..end)
    }

    /// Snapshot keyframe-aligned packets covering `[req_start, req_end]`.
    fn snapshot_window(
        &self,
        req_start: f64,
        req_end: f64,
    ) -> Option<(StreamMeta, Vec<EncodedPacket>)> {
        let meta = self.meta.clone()?;
        self.buffered_range(req_start..req_end)?;

        // Normally one GOP per second. A stalled capture can stretch a GOP
        // across minutes. In that case start at the first decodable frame
        // inside the requested window, or decline the save if none exists.
        let mut start_idx: Option<usize> = None;
        for &seq in &self.keyframe_seqs {
            let i = (seq - self.head_seq) as usize;
            let p = &self.packets[i];
            if p.gen != meta.gen {
                continue;
            }
            if p.pts_secs <= req_start {
                if req_start - p.pts_secs <= 1.0 {
                    start_idx = Some(i);
                }
            } else if start_idx.is_none() && p.pts_secs < req_end {
                start_idx = Some(i);
                break;
            } else {
                break;
            }
        }
        let start_idx = start_idx?;

        let count = self
            .packets
            .iter()
            .skip(start_idx)
            .take_while(|p| p.gen == meta.gen && p.pts_secs <= req_end)
            .count();
        if count == 0 {
            return None;
        }
        let mut out = Vec::with_capacity(count);
        out.extend(self.packets.iter().skip(start_idx).take(count).cloned());
        // A held picture can extend past a delayed clip request. Trim its
        // duration in the snapshot only, keeping the live history intact.
        if let Some(last) = out.last_mut() {
            let frame = 1.0 / meta.fps.max(1) as f64;
            if last.duration_secs > frame + 0.001 {
                last.duration_secs = last.duration_secs.min((req_end - last.pts_secs).max(frame));
            }
        }
        Some((meta, out))
    }
}

struct WorkerHandle {
    stop: Arc<AtomicBool>,
    join: JoinHandle<()>,
    config: VideoCaptureConfig,
}

pub(crate) struct VideoFrameSnapshot {
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub hdr_tonemapped: bool,
    pub hdr_active: bool,
}

struct ScreenshotRequest {
    monitor: isize,
    reply: crossbeam_channel::Sender<Result<VideoFrameSnapshot>>,
}

#[derive(Default)]
struct ScreenshotSlot {
    pending: AtomicBool,
    req: Mutex<Option<ScreenshotRequest>>,
}

pub struct VideoRecorder {
    epoch: Instant,
    ring: Arc<Mutex<VideoRingBuffer>>,
    status: Arc<Mutex<VideoStatus>>,
    live_config: Arc<Mutex<VideoCaptureConfig>>,
    screenshot_slot: Arc<ScreenshotSlot>,
    worker: Mutex<Option<WorkerHandle>>,
    retiring: Mutex<Option<JoinHandle<()>>>,
}

impl VideoRecorder {
    pub fn new(epoch: Instant, settings: &Settings) -> Arc<Self> {
        Arc::new(Self {
            epoch,
            ring: Arc::new(Mutex::new(VideoRingBuffer::default())),
            status: Arc::new(Mutex::new(VideoStatus::default())),
            live_config: Arc::new(Mutex::new(VideoCaptureConfig::from_settings(settings))),
            screenshot_slot: Arc::new(ScreenshotSlot::default()),
            worker: Mutex::new(None),
            retiring: Mutex::new(None),
        })
    }

    #[cfg(test)]
    pub fn live_ignored_block_exes(&self) -> Vec<String> {
        self.live_config.lock().ignored_block_exes.clone()
    }

    /// Grabs the latest full-resolution, HDR-tone-mapped GPU frame directly from the
    /// active video capture session so screenshots never collide with DXGI's single-session
    /// per-process duplication limit. Returns `None` when video capture isn't active.
    pub(crate) fn snapshot_frame(
        &self,
        monitor: isize,
        timeout: Duration,
    ) -> Option<Result<VideoFrameSnapshot>> {
        if !self.is_running() {
            return None;
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        {
            let mut slot = self.screenshot_slot.req.lock();
            *slot = Some(ScreenshotRequest { monitor, reply: tx });
            self.screenshot_slot.pending.store(true, Ordering::Release);
        }
        match rx.recv_timeout(timeout) {
            Ok(res) => Some(res),
            Err(_) => {
                let mut slot = self.screenshot_slot.req.lock();
                if slot.as_ref().is_some_and(|r| r.monitor == monitor) {
                    *slot = None;
                    self.screenshot_slot.pending.store(false, Ordering::Release);
                }
                None
            }
        }
    }

    pub fn now_secs(&self) -> f64 {
        self.epoch.elapsed().as_secs_f64()
    }

    pub fn status(&self) -> VideoStatus {
        self.status.lock().clone()
    }

    pub fn capture_block(&self) -> Option<CaptureBlock> {
        self.status.lock().blocked.clone()
    }

    pub fn take_capture_block(&self) -> Option<CaptureBlock> {
        self.status.lock().blocked.take()
    }

    pub fn clear_block(&self) {
        self.status.lock().blocked = None;
    }

    /// On-demand diagnostics snapshot of video encoder & ring buffer health (zero runtime cost).
    pub fn diagnostics(&self) -> VideoDiagnostics {
        let status = self.status.lock().clone();
        let now = self.now_secs();
        let ring = self.ring.lock();
        VideoDiagnostics {
            status,
            codec: ring
                .meta
                .as_ref()
                .map(|m| m.codec.as_str())
                .unwrap_or("none"),
            buffered_secs: ring.buffered_seconds(now),
            buffer_mb: ring.total_bytes as f64 / (1024.0 * 1024.0),
            drive_mb: ring.drive_bytes as f64 / (1024.0 * 1024.0),
            buffered_packets: ring.packets.len(),
            buffered_keyframes: ring.keyframe_seqs.len(),
        }
    }

    pub fn buffered_seconds(&self, now: Option<f64>) -> f64 {
        let now = now.unwrap_or_else(|| self.now_secs());
        self.ring.lock().buffered_seconds(now)
    }

    pub fn buffered_range(&self, window: Range<f64>) -> Option<Range<f64>> {
        self.ring.lock().buffered_range(window)
    }

    /// Pin rolling buffer retention so keyframes needed from `since` onward are not evicted
    /// while a delayed prompt or forward clip is waiting to save.
    pub fn set_retain_since(&self, since: Option<f64>) {
        self.ring.lock().retain_since = since;
    }

    /// Lets a long buffer keep its older video on the drive.
    pub fn set_drive_buffer(&self, on: bool) {
        let mut ring = self.ring.lock();
        if ring.spill_folder.is_some() != on {
            ring.spill_folder = on.then(spill::folder).flatten();
            ring.spill_failed = false;
        }
    }

    /// The drive couldn't be used, so the whole buffer is in memory again.
    pub fn drive_buffer_failed(&self) -> bool {
        let ring = self.ring.lock();
        ring.spill_failed && ring.spill_folder.is_some()
    }

    pub fn latest_buffered_ts(&self) -> Option<f64> {
        self.ring
            .lock()
            .packets
            .back()
            .map(|p| p.pts_secs + p.duration_secs)
    }

    /// Ask the capture loop to recheck the actual buffer before rebuilding.
    /// Never join a potentially blocked driver thread from the controller.
    pub(super) fn check_output(&self, allow_repair: bool) -> (bool, bool, u32) {
        let stopped = self
            .worker
            .lock()
            .as_ref()
            .is_none_or(|w| w.join.is_finished());
        let mut st = self.status.lock();
        if st.blocked.is_some() {
            return (false, false, st.restarts);
        }
        let stalled = st.active
            && st
                .stream_started
                .is_some_and(|t| t.elapsed().as_secs() >= 10)
            && self.ring.lock().needs_recovery(self.now_secs());
        st.check_output = allow_repair && !stopped && stalled;
        (
            stopped,
            stalled || !st.active || st.error.is_some(),
            st.restarts,
        )
    }

    pub fn is_running(&self) -> bool {
        self.worker.lock().is_some()
    }

    /// Ensure capture thread matches desired running state & settings.
    pub fn sync(self: &Arc<Self>, should_run: bool, settings: &Settings) {
        self.sync_with_defer_clear(should_run, false, settings);
    }

    /// Ensure capture thread matches desired running state & settings.
    /// When `should_run` is `false` and `defer_clear` is `true`, stops capturing new frames
    /// immediately while keeping the already-buffered GOP ring intact until in-flight savers finish.
    pub fn sync_with_defer_clear(
        self: &Arc<Self>,
        should_run: bool,
        defer_clear: bool,
        settings: &Settings,
    ) {
        let desired = VideoCaptureConfig::from_settings(settings);
        *self.live_config.lock() = desired.clone();

        let mut guard = self.worker.lock();
        if !should_run {
            if let Some(w) = guard.take() {
                w.stop.store(true, Ordering::Release);
                *self.retiring.lock() = Some(w.join);
            }
            if !defer_clear {
                self.ring.lock().clear();
            }
            winutil::trim_working_set();
            let mut st = self.status.lock();
            st.active = false;
            st.error = None;
            return;
        }

        let need_restart = match guard.as_ref() {
            None => true,
            Some(w) => w.config.capture_shape_differs(&desired) || w.join.is_finished(),
        };

        if !need_restart {
            if let Some(w) = guard.as_mut() {
                w.config = desired;
            }
            return;
        }

        if let Some(old) = guard.take() {
            old.stop.store(true, Ordering::Release);
            *self.retiring.lock() = Some(old.join);
        }

        self.ring.lock().clear();
        self.status.lock().blocked = None;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop);
        let ring = Arc::clone(&self.ring);
        let status = Arc::clone(&self.status);
        let live_cfg = Arc::clone(&self.live_config);
        let screenshot_slot = Arc::clone(&self.screenshot_slot);
        let epoch = self.epoch;
        let cfg_clone = desired.clone();
        let previous = self.retiring.lock().take();

        match std::thread::Builder::new()
            .name("video-capture".to_string())
            .spawn(move || {
                // Serialize driver teardown and startup without blocking the UI/controller lock.
                if let Some(previous) = previous {
                    let since = Instant::now();
                    while !previous.is_finished() {
                        if since.elapsed() > Duration::from_secs(3)
                            && !stop_c.load(Ordering::Acquire)
                        {
                            status.lock().error =
                                Some("Waiting for the previous display to stop".into());
                        }
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    let _ = previous.join();
                }
                if stop_c.load(Ordering::Acquire) {
                    return;
                }
                capture_thread_main(
                    epoch,
                    cfg_clone,
                    live_cfg,
                    ring,
                    status,
                    screenshot_slot,
                    stop_c,
                );
            }) {
            Ok(join) => {
                *guard = Some(WorkerHandle {
                    stop,
                    join,
                    config: desired,
                });
            }
            Err(e) => {
                log::warn!("Failed to spawn video capture thread: {e}");
                let mut st = self.status.lock();
                st.active = false;
                st.error = Some(format!("Couldn't start video capture thread: {e}"));
            }
        }
    }

    pub fn stop(&self) {
        let handle = self.worker.lock().take();
        if let Some(w) = handle {
            w.stop.store(true, Ordering::Release);
            *self.retiring.lock() = Some(w.join);
        }
        self.ring.lock().clear();
        let mut st = self.status.lock();
        st.active = false;
    }

    #[cfg(test)]
    pub(crate) fn set_capture_block_for_test(&self, block: Option<CaptureBlock>) {
        self.status.lock().blocked = block;
    }

    #[cfg(test)]
    pub(crate) fn retain_since_for_test(&self) -> Option<f64> {
        self.ring.lock().retain_since
    }

    #[cfg(test)]
    pub(crate) fn seed_test_packets(&self, start_sec: u32, count: u32) {
        let mut rb = self.ring.lock();
        let gen = rb.start_stream(
            VideoCodec::H264,
            1280,
            720,
            30,
            8_000_000,
            vec![0, 0, 0, 1, 0x67],
            Vec::new(),
        );
        for i in 0..count {
            rb.push(
                EncodedPacket {
                    pts_secs: (start_sec + i) as f64,
                    duration_secs: 1.0,
                    is_keyframe: true,
                    gen,
                    data: vec![0u8; 64].into(),
                },
                300.0,
            );
        }
    }

    /// Snapshot `[start_ts, end_ts]` from the video buffer + matching audio from `audio_recorder`
    /// and write an `.mp4` clip atomically. Safe to call from a background worker thread.
    pub fn save_clip_window(
        &self,
        audio_recorder: &AudioRecorder,
        settings: &Settings,
        start_ts: f64,
        end_ts: f64,
        folder_override: Option<&Path>,
        _sound: &str,
        game: &str,
    ) -> Result<Option<(String, u32)>> {
        let Some((meta, packets)) = self.ring.lock().snapshot_window(start_ts, end_ts) else {
            return Ok(None);
        };
        if packets.is_empty() {
            return Ok(None);
        }

        let video_start = packets.first().unwrap().pts_secs;
        let captured_end = packets
            .last()
            .map(|p| p.pts_secs + p.duration_secs)
            .unwrap_or(end_ts);
        // Never mix audio past the last encoded frame, even on a short encoder delay.
        if end_ts - captured_end > 1.0 {
            log::warn!(
                "Video ended {:.1}s early; display capture was interrupted",
                end_ts - captured_end
            );
        }
        let video_end = captured_end.min(end_ts);
        let actual_dur = (video_end - video_start).max(0.5);

        let mix = recorder::AudioMixConfig::from_settings(settings);
        let audio_pcm = audio_recorder
            .mix_range_with_mix(video_start, video_end, &mix, true)
            .map(|(pcm, _)| pcm);

        let base_dir = folder_override
            .map(Path::to_path_buf)
            .unwrap_or_else(|| config::audio_clips_folder(settings));
        let target_dir = base_dir.join(recorder::game_folder_name(game));
        fs::create_dir_all(&target_dir)
            .with_context(|| format!("creating {}", target_dir.display()))?;

        let stamp = Local::now().format("%Y-%m-%d_%H-%M-%S").to_string();
        let stem = format!("{}_{}", recorder::safe_slug(game, "Desktop"), stamp);
        // Keep `.mp4` extension on temp path so MFCreateSinkWriterFromURL selects the MPEG-4 sink.
        let tmp_path = recorder::unique_temp_path(&target_dir, &stem, ".mp4");

        let mux_res = mux_mp4(
            &tmp_path,
            &meta,
            &packets,
            audio_pcm.as_deref(),
            video_start,
        );
        if let Err(e) = mux_res {
            let _ = fs::remove_file(&tmp_path);
            return Err(e);
        }

        let out_path = recorder::publish_unique_file(&tmp_path, &target_dir, &stem, ".mp4")
            .map_err(|e| {
                let _ = fs::remove_file(&tmp_path);
                e
            })?;

        if super::crashlog::DETAILED.load(Ordering::Relaxed) {
            log::info!(
                "saved built-in video clip: {} ({:.1} s, {}x{} @ {} fps, {} packets)",
                out_path.display(),
                actual_dur,
                meta.width,
                meta.height,
                meta.fps,
                packets.len()
            );
        } else {
            log::info!(
                "saved built-in video clip ({:.1} s, {}x{} @ {} fps, {} packets)",
                actual_dur,
                meta.width,
                meta.height,
                meta.fps,
                packets.len()
            );
        }
        Ok(Some((
            out_path.to_string_lossy().into_owned(),
            (actual_dur.round() as u32).max(1),
        )))
    }
}

// ============================================================================
// Capture Loop (DXGI Desktop Duplication + GPU NV12 + MF H.264)
// ============================================================================

fn capture_thread_main(
    epoch: Instant,
    initial_cfg: VideoCaptureConfig,
    live_cfg: Arc<Mutex<VideoCaptureConfig>>,
    ring: Arc<Mutex<VideoRingBuffer>>,
    status: Arc<Mutex<VideoStatus>>,
    screenshot_slot: Arc<ScreenshotSlot>,
    stop: Arc<AtomicBool>,
) {
    let _com = com_init_mta();
    ensure_mf_started();

    let mut minecraft: Option<MinecraftCapture> = None;
    let mut last_probe: Option<Instant> = None;
    let mut last_logged_err = String::new();
    let mut denials = 0u32;
    let mut short_runs = 0u32;
    let mut fallback = Vec::new();
    let mut force_software = false;
    let mut force_h264 = false;
    // Some GPUs can't encode above 60 fps. Fall back instead of failing.
    let mut fps_cap: Option<u32> = None;

    'capture: while !stop.load(Ordering::Acquire) {
        let cfg = {
            let mut c = initial_cfg.clone();
            let live = live_cfg.lock();
            c.capture_cursor = live.capture_cursor;
            c.keep_secs = live.keep_secs;
            c
        };

        let mut capturer = match DxgiCapturer::open(cfg.monitor, &cfg.display_id) {
            Ok(c) => c,
            Err(OpenCaptureErr::AccessDenied { monitor, error }) => {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                if winutil::desktop_is_locked() {
                    sleep_interruptible(&stop, Duration::from_secs(3));
                    continue;
                }
                let ignored = live_cfg.lock().ignored_block_exes.clone();
                if stop_for_denial(&status, &mut denials, monitor, &error, &ignored) {
                    break 'capture;
                }
                sleep_interruptible(&stop, Duration::from_secs(1));
                continue;
            }
            Err(OpenCaptureErr::Other(e)) => {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                let msg = format!("{e:#}");
                if msg != last_logged_err {
                    log::warn!("Screen capture init failed: {msg}");
                    last_logged_err = msg.clone();
                }
                {
                    let mut st = status.lock();
                    st.active = false;
                    st.error = Some(msg);
                }
                sleep_interruptible(&stop, Duration::from_secs(2));
                continue;
            }
        };

        let (out_w, out_h) = compute_output_size(capturer.width, capturer.height, &cfg.resolution);
        let fps =
            config::capture_fps(cfg.fps, capturer.refresh_hz).min(fps_cap.unwrap_or(u32::MAX));
        let desired_codec = if force_h264 {
            VideoCodec::H264
        } else {
            cfg.format
        };

        let mut converter = match BgraToNv12::new(&capturer, out_w, out_h) {
            Ok(c) => c,
            Err(e) => {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                let msg = format!("Color converter init failed: {e:#}");
                if msg != last_logged_err {
                    log::warn!("{msg}");
                    last_logged_err = msg.clone();
                }
                {
                    let mut st = status.lock();
                    st.active = false;
                    st.error = Some(msg);
                }
                sleep_interruptible(&stop, Duration::from_secs(2));
                continue;
            }
        };

        let mut active_codec = desired_codec;
        let mut bitrate_bps = active_codec.effective_bitrate_bps(cfg.bitrate_mbps);

        let mut encoder = match if force_software {
            active_codec = VideoCodec::H264;
            bitrate_bps = active_codec.effective_bitrate_bps(cfg.bitrate_mbps);
            MfVideoEncoder::new_software_h264(out_w, out_h, fps, bitrate_bps)
        } else {
            match MfVideoEncoder::new(
                active_codec,
                &capturer.device,
                converter.uses_gpu_nv12(),
                out_w,
                out_h,
                fps,
                bitrate_bps,
            ) {
                Ok(enc) => Ok(enc),
                Err(e) if fps > 60 => Err(e),
                Err(e) if active_codec != VideoCodec::H264 => {
                    log::warn!(
                        "{} hardware encoder init failed ({e:#}); falling back to H.264",
                        active_codec.display_name()
                    );
                    fallback.push(format!(
                        "{} init failed: {e:#}",
                        active_codec.display_name()
                    ));
                    force_h264 = true;
                    active_codec = VideoCodec::H264;
                    bitrate_bps = active_codec.effective_bitrate_bps(cfg.bitrate_mbps);
                    MfVideoEncoder::new(
                        VideoCodec::H264,
                        &capturer.device,
                        converter.uses_gpu_nv12(),
                        out_w,
                        out_h,
                        fps,
                        bitrate_bps,
                    )
                }
                Err(e) => Err(e),
            }
        } {
            Ok(enc) => enc,
            Err(e) if fps > 60 => {
                log::warn!(
                    "{} encoder can't record at {fps} fps ({e:#}); using 60 fps",
                    active_codec.display_name()
                );
                fallback.push(format!("{fps} fps init failed: {e:#}"));
                fps_cap = Some(60);
                continue;
            }
            Err(e) => {
                let msg = format!("{} encoder init failed: {e:#}", active_codec.display_name());
                if msg != last_logged_err {
                    log::warn!("{msg}");
                    last_logged_err = msg.clone();
                }
                {
                    let mut st = status.lock();
                    st.active = false;
                    st.error = Some(msg);
                }
                sleep_interruptible(&stop, Duration::from_secs(3));
                continue;
            }
        };

        last_logged_err.clear();
        log::info!(
            "Screen recorder active: monitor {} ({}x{} -> {}x{} @ {} fps, {:.1} Mbps {}, {})",
            cfg.monitor,
            capturer.width,
            capturer.height,
            out_w,
            out_h,
            fps,
            bitrate_bps as f64 / 1_000_000.0,
            active_codec.display_name(),
            encoder.name
        );

        let mut buffer = ring.lock();
        if stop.load(Ordering::Acquire) {
            break;
        }
        let stream_gen = buffer.start_stream(
            active_codec,
            out_w,
            out_h,
            fps,
            bitrate_bps,
            encoder.sps_pps.clone(),
            encoder.user_data.clone(),
        );
        drop(buffer);
        {
            let mut st = status.lock();
            st.active = true;
            st.encoder_name = encoder.name.clone();
            st.hardware = encoder.is_hardware;
            st.gpu_conversion = converter.uses_gpu_nv12();
            st.direct_input = encoder.uses_d3d11_input;
            let mut reasons = fallback.clone();
            reasons.extend(encoder.fallback.clone());
            reasons.extend(converter.fallback.clone());
            st.fallback = reasons.join("; ");
            st.output_fps = None;
            st.check_output = false;
            st.stream_started = Some(Instant::now());
            st.stream_codec = Some(active_codec.as_str());
            st.last_output = None;
            st.missed_frames = 0;
            st.width = out_w;
            st.height = out_h;
            st.fps = fps;
            st.error = None;
        }

        let frame_dur_secs = 1.0 / (fps as f64);
        let frame_dur = Duration::from_secs_f64(frame_dur_secs);
        let pacer = FramePacer::new();
        let mut next_tick = Instant::now();
        let run_started = next_tick;
        let mut have_first_frame = false;
        #[cfg(test)]
        let mut last_tick_revision = capturer.desktop_revision;
        let mut loss_streak = 0u32;
        let mut produced_any_packet = false;
        let mut sample_start = next_tick;
        let mut output_frames = 0u64;
        let mut missed = 0u64;
        let mut last_output = None;
        let mut last_keyframe = None::<f64>;
        let mut last_request = f64::NEG_INFINITY;
        let mut previous = None;
        let mut pixels = pixel_check::PixelCheck::default();
        let mut submitted = f64::NEG_INFINITY;
        let mut completed = f64::NEG_INFINITY;
        let mut skipped_static = 0;
        let mut held_since_key = false;
        status.lock().skipped_static = 0;

        while !stop.load(Ordering::Acquire) {
            // DXGI accumulates desktop changes between acquisitions. Take the
            // latest image once per output tick so intermediate presents never
            // overwrite a full GPU copy before the encoder can use it.
            if let Some(remaining) = next_tick.checked_duration_since(Instant::now()) {
                pacer.sleep(remaining);
                if stop.load(Ordering::Acquire) {
                    break;
                }
            }
            let frame = capturer.poll_frame(0);
            #[cfg(test)]
            let frame = if std::mem::take(&mut status.lock().inject_loss) {
                let code = if capturer.last_loss.is_some() {
                    DXGI_ERROR_INVALID_CALL
                } else {
                    DXGI_ERROR_ACCESS_LOST
                };
                Err(duplication_error(windows::core::Error::from_hresult(code)))
            } else {
                frame
            };
            match frame {
                Ok(true) => {
                    #[cfg(test)]
                    {
                        status.lock().fresh_frames += 1;
                    }
                    have_first_frame = true;
                    if loss_streak > 0
                        && capturer
                            .last_loss
                            .is_some_and(|t| t.elapsed() > Duration::from_secs(1))
                    {
                        status.lock().error = None;
                        loss_streak = 0;
                        log::info!("Display capture is stable again");
                    }
                }
                Ok(false) => {}
                Err(CaptureErr::ProtectedDenied(error)) => {
                    if winutil::desktop_is_locked() {
                        break;
                    }
                    let ignored = live_cfg.lock().ignored_block_exes.clone();
                    if stop_for_denial(&status, &mut denials, capturer.monitor, &error, &ignored) {
                        break 'capture;
                    }
                    break;
                }
                Err(CaptureErr::AccessLost) => {
                    if capturer
                        .last_loss
                        .is_none_or(|t| t.elapsed() > Duration::from_secs(5))
                    {
                        loss_streak = 0;
                    }
                    loss_streak += 1;
                    if loss_streak >= 3
                        && last_probe.is_none_or(|t| t.elapsed() >= Duration::from_secs(3))
                    {
                        last_probe = Some(Instant::now());
                        if let Some(guard) = MinecraftCapture::try_enable(&capturer) {
                            // GLFW can reset the same window on alt-tab. Transfer
                            // ownership without undoing the newly queued resize.
                            if let Some(previous) = minecraft.as_mut() {
                                if previous.hwnd == guard.hwnd && previous.pid == guard.pid {
                                    previous.applied = false;
                                }
                            }
                            minecraft = Some(guard);
                        } else if minecraft.as_ref().is_some_and(|g| !g.owns_window()) {
                            minecraft = None;
                        }
                    }
                    if loss_streak == 4 {
                        let msg = "Display capture keeps disconnecting. Try windowed mode instead of fullscreen.";
                        log::warn!("{msg}");
                        status.lock().error = Some(msg.into());
                    }
                    // Replacing just the frame source keeps the encoder, timestamps,
                    // keyframes and any pending clip's pre-roll intact.
                    let manual = ring.lock().manual_since.is_some();
                    match capturer.reconnect(&stop, manual, loss_streak) {
                        Ok(()) => {}
                        Err(ReconnectErr::AccessDenied(error)) => {
                            if winutil::desktop_is_locked() {
                                break;
                            }
                            let ignored = live_cfg.lock().ignored_block_exes.clone();
                            if stop_for_denial(
                                &status,
                                &mut denials,
                                capturer.monitor,
                                &error,
                                &ignored,
                            ) {
                                break 'capture;
                            }
                            break;
                        }
                        Err(ReconnectErr::Other(e)) => {
                            status
                                .lock()
                                .restarting(format!("Capture source changed: {e:#}"));
                            log::warn!("Rebuilding capture pipeline: {e:#}");
                            break;
                        }
                    }
                    #[cfg(test)]
                    {
                        status.lock().reconnections += 1;
                    }
                    previous = None;
                    have_first_frame = false;
                    next_tick = Instant::now();
                    continue;
                }
                Err(CaptureErr::Fatal(e)) => {
                    status
                        .lock()
                        .restarting(format!("Screen capture error: {e:#}"));
                    log::warn!("Screen capture error: {e:#}");
                    break;
                }
            }

            // Advance cadence without accumulating runaway drift after sleep/stalls
            #[cfg(test)]
            {
                let copies = capturer.desktop_revision.saturating_sub(last_tick_revision);
                if copies > 1 {
                    status.lock().overwritten_frames += copies - 1;
                }
                last_tick_revision = capturer.desktop_revision;
            }
            next_tick += frame_dur;
            let cur_now = Instant::now();
            if next_tick + frame_dur * 3 < cur_now {
                // Count only deadlines actually discarded by this reset. No new
                // desktop image on an unchanged screen is not a missed frame.
                if have_first_frame {
                    missed += skipped_deadlines(cur_now - next_tick, frame_dur);
                }
                next_tick = cur_now;
            }

            let elapsed = cur_now.duration_since(sample_start);
            if elapsed >= Duration::from_secs(2) {
                let mut st = status.lock();
                st.output_fps = Some(output_frames as f64 / elapsed.as_secs_f64());
                st.missed_frames = missed;
                st.skipped_static = std::mem::take(&mut skipped_static);
                st.last_output = last_output;
                if std::mem::take(&mut st.check_output) {
                    let rb = ring.lock();
                    if rb.retain_since.is_none() && rb.needs_recovery(epoch.elapsed().as_secs_f64())
                    {
                        log::warn!(
                            "Recording check: no usable video for 10 seconds, restarting capture"
                        );
                        st.restarting("No usable video for 10 seconds".into());
                        break;
                    }
                }
                if capturer.main_display_moved() {
                    let rb = ring.lock();
                    if rb.retain_since.is_none() && rb.manual_since.is_none() {
                        log::info!("Main display changed, moving capture to it");
                        st.restarting("Main display changed".into());
                        break;
                    }
                }
                sample_start = cur_now;
                output_frames = 0;
            }
            #[cfg(test)]
            if status.lock().simulate_no_output {
                continue;
            }
            if !have_first_frame {
                continue;
            }

            if screenshot_slot.pending.load(Ordering::Relaxed) {
                let req = {
                    let mut guard = screenshot_slot.req.lock();
                    screenshot_slot.pending.store(false, Ordering::Release);
                    guard.take()
                };
                if let Some(req) = req {
                    let reply = if req.monitor != capturer.monitor {
                        Err(anyhow!("Video recorder is capturing a different monitor"))
                    } else {
                        crate::core::screenshot::readback_bgra(
                            &capturer.device,
                            &capturer.context,
                            &capturer.latest_bgra,
                            capturer.width,
                            capturer.height,
                        )
                        .map(|pixels| VideoFrameSnapshot {
                            pixels,
                            width: capturer.width,
                            height: capturer.height,
                            hdr_tonemapped: capturer.tone_map.is_some(),
                            hdr_active: hdr::is_on(&capturer.output),
                        })
                    };
                    let _ = req.reply.send(reply);
                }
            }

            let (capture_cursor, keep_secs_u32, skip) = {
                let lc = live_cfg.lock();
                (lc.capture_cursor, lc.keep_secs, lc.skip_unchanged_frames)
            };
            let keep_secs =
                (keep_secs_u32 as f64 + VIDEO_BUFFER_MARGIN).clamp(5.0, VIDEO_MAX_BUFFER_SECONDS);

            let cursor = DxgiCapturer::cursor_state(capture_cursor);
            let picture = (capturer.desktop_revision, cursor);
            let pts_secs = epoch.elapsed().as_secs_f64();
            // Never wait for a new desktop event to resume. Check at every
            // normal deadline, including cursor-only changes between presents.
            // Keep sync points within the ring's one-second lookback allowance.
            if !skip {
                pixels = pixel_check::PixelCheck::default();
            }
            let force_key = std::mem::take(&mut ring.lock().request_key);
            let unchanged = skip
                && !force_key
                && previous.is_some_and(|(revision, old_cursor)| {
                    old_cursor == cursor
                        && (revision == picture.0 || pixels.matches(&capturer, revision))
                });
            let key_due = last_keyframe.is_some_and(|at| pts_secs - at >= 0.85);
            let pending = completed + 0.0001 < submitted;
            let drain_pending =
                pending && encoder.is_async && pts_secs - submitted < 1.5 * frame_dur_secs;
            let hold =
                unchanged && (drain_pending || (!pending && last_keyframe.is_some() && !key_due));
            let result = if hold {
                previous = Some(picture);
                // Hardware encoders often deliver the last picture a tick later.
                // Drain it even if we have nothing new to submit.
                let mut out = Vec::new();
                if pending {
                    encoder.poll_async_events(&mut out).map(|_| out)
                } else {
                    Ok(out)
                }
            } else {
                submitted = pts_secs;
                let converted = converter.convert(&capturer, cursor, encoder.uses_d3d11_input);
                previous = (!converter.cursor.missed).then_some(picture); // retry failed cursor draws
                let nv12_input = match converted {
                    Ok(inp) => inp,
                    Err(e) => {
                        status
                            .lock()
                            .restarting(format!("Color conversion failed: {e:#}"));
                        log::warn!("BGRA->NV12 convert failed: {e:#}");
                        break;
                    }
                };

                // If a driver ignores the request, keep submitting at full
                // rate until a real keyframe arrives.
                if force_key
                    || (held_since_key && key_due && pts_secs - last_request >= 0.5)
                    || (last_keyframe.is_some_and(|at| pts_secs - at > 1.0 + 3.0 * frame_dur_secs)
                        && pts_secs - last_request >= 1.0)
                {
                    last_request = pts_secs;
                    if let Ok(api) = encoder.mft.cast::<ICodecAPI>() {
                        set_codec_u32(&api, &CODECAPI_AVEncVideoForceKeyFrame, 1);
                    }
                }
                encoder.encode_frame(nv12_input, pts_secs, frame_dur_secs, &stop)
            };
            match result {
                Ok(packets) => {
                    if !packets.is_empty() {
                        produced_any_packet = true;
                        output_frames += packets.len() as u64;
                        last_output = Some(cur_now);
                        let mut rb = ring.lock();
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        if !encoder.user_data.is_empty() {
                            rb.update_user_data(stream_gen, encoder.user_data.clone());
                        }
                        for (pkt_pts, pkt_dur, is_kf, bytes, sps_pps_opt) in packets {
                            if is_kf {
                                held_since_key = false;
                                last_keyframe = Some(pkt_pts);
                            }
                            completed = pkt_pts;
                            if let Some(sps_pps) = sps_pps_opt {
                                rb.update_sps_pps(stream_gen, sps_pps);
                            }
                            rb.push(
                                EncodedPacket {
                                    pts_secs: pkt_pts,
                                    duration_secs: pkt_dur,
                                    is_keyframe: is_kf,
                                    gen: stream_gen,
                                    data: bytes.into(),
                                },
                                keep_secs,
                            );
                        }
                    }
                    if hold && completed + 0.0001 >= submitted {
                        let mut tail = ring.lock();
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        if let Some(feed) = &tail.game_feed {
                            feed.extend_tail(pts_secs + frame_dur_secs);
                        }
                        if let Some(last) = tail.packets.back_mut() {
                            last.duration_secs = pts_secs + frame_dur_secs - last.pts_secs;
                            skipped_static += 1;
                            held_since_key = true;
                        }
                    }
                }
                Err(e) => {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    status
                        .lock()
                        .restarting(format!("{} encoder: {e:#}", active_codec.display_name()));
                    log::warn!(
                        "{} encode error (will re-init): {e:#}",
                        active_codec.display_name()
                    );
                    if !produced_any_packet && !force_software && fallback.len() < 5 {
                        fallback.push(format!(
                            "{} at {fps} fps failed: {e:#}",
                            active_codec.display_name()
                        ));
                    }
                    if !produced_any_packet && fps > 60 {
                        log::warn!(
                            "Encoder failed at {fps} fps before producing output; using 60 fps"
                        );
                        fps_cap = Some(60);
                    } else if !produced_any_packet
                        && active_codec != VideoCodec::H264
                        && !force_h264
                    {
                        log::warn!(
                            "Hardware {} encoder failed before producing output; falling back to H.264",
                            active_codec.display_name()
                        );
                        force_h264 = true;
                    } else if !produced_any_packet && encoder.is_hardware && !force_software {
                        log::warn!("Hardware H.264 encoder failed before producing output; falling back to software encoder");
                        force_software = true;
                    }
                    break;
                }
            }
        }

        encoder.shutdown();
        drop(encoder);
        drop(converter);
        unsafe {
            capturer.context.ClearState();
            capturer.context.Flush();
        }
        drop(capturer);
        if run_started.elapsed() >= Duration::from_secs(10) {
            denials = 0;
            short_runs = 0;
        }
        if !stop.load(Ordering::Acquire) {
            sleep_interruptible(&stop, rebuild_delay(short_runs));
            short_runs += 1;
        }
    }

    if !stop.load(Ordering::Acquire) {
        let mut st = status.lock();
        st.active = false;
    }
}

#[link(name = "winmm")]
extern "system" {
    fn timeBeginPeriod(u_period: u32) -> u32;
    fn timeEndPeriod(u_period: u32) -> u32;
}

const TIMERR_NOERROR: u32 = 0;

/// High-resolution sleep pacer for the video capture loop.
///
/// Uses a Windows 10 1803+ high-resolution waitable timer so 60/120/240 FPS
/// capture stays evenly paced even when minimized to the tray or when no other
/// app has raised Windows' global timer tick. Falls back to `timeBeginPeriod(1)`
/// on older Windows builds, releasing the timer automatically on drop.
struct FramePacer {
    timer: Option<HANDLE>,
    period_ms: Option<u32>,
}

impl FramePacer {
    fn new() -> Self {
        let timer = unsafe {
            CreateWaitableTimerExW(
                None,
                PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
            .ok()
        };
        if timer.is_some() {
            return Self {
                timer,
                period_ms: None,
            };
        }
        let period_ms = unsafe { (timeBeginPeriod(1) == TIMERR_NOERROR).then_some(1) };
        Self {
            timer: None,
            period_ms,
        }
    }

    fn sleep(&self, remaining: Duration) {
        if remaining.is_zero() {
            return;
        }
        if let Some(handle) = self.timer {
            let ticks = (remaining.as_nanos() / 100).clamp(1, i64::MAX as u128) as i64;
            let due = -ticks;
            let armed = unsafe { SetWaitableTimer(handle, &due, 0, None, None, false).is_ok() };
            if armed {
                unsafe {
                    let _ = WaitForSingleObject(handle, INFINITE);
                }
                return;
            }
        }
        std::thread::sleep(remaining);
    }
}

impl Drop for FramePacer {
    fn drop(&mut self) {
        if let Some(handle) = self.timer.take() {
            unsafe {
                let _ = CloseHandle(handle);
            }
        }
        if let Some(ms) = self.period_ms.take() {
            unsafe {
                let _ = timeEndPeriod(ms);
            }
        }
    }
}

// ============================================================================
// DXGI Desktop Duplication
// ============================================================================

enum CaptureErr {
    AccessLost,
    ProtectedDenied(windows::core::Error),
    Fatal(anyhow::Error),
}

enum OpenCaptureErr {
    AccessDenied {
        monitor: isize,
        error: windows::core::Error,
    },
    Other(anyhow::Error),
}

enum ReconnectErr {
    AccessDenied(windows::core::Error),
    Other(anyhow::Error),
}

fn is_capture_denied(hr: HRESULT) -> bool {
    hr == E_ACCESSDENIED || hr == DXGI_ERROR_ACCESS_DENIED
}

/// Windows also denies capture briefly around permission prompts and display changes.
/// Give up at once only when a protected app is really open, otherwise after a few tries.
fn stop_for_denial(
    status: &Mutex<VideoStatus>,
    denials: &mut u32,
    monitor: isize,
    error: &windows::core::Error,
    ignored_exes: &[String],
) -> bool {
    *denials += 1;
    let app = winutil::find_protected_app(Some(monitor), ignored_exes);
    let mut st = status.lock();
    if app.is_none() && *denials < 4 {
        log::info!("Display capture denied ({error}); trying again");
        st.restarting(format!("Display capture denied ({error})"));
        return false;
    }
    // The app's name can be a window title, so only Detailed logs get the program's file name.
    let exe = app
        .as_ref()
        .filter(|_| super::crashlog::DETAILED.load(Ordering::Relaxed))
        .map_or("an open app", |a| a.exe.as_str());
    log::info!("Display capture denied by {exe} ({error}); stopping capture");
    st.active = false;
    st.error = None;
    st.blocked = Some(CaptureBlock {
        app,
        reason: format!("Display capture denied ({error})"),
    });
    true
}

/// Every reconnect can make the whole screen flicker while something else fights for the
/// display. Retry quickly at first, then leave the PC alone for longer and longer.
fn reconnect_delay(streak: u32) -> Duration {
    Duration::from_millis(match streak {
        0..=6 => 300,
        7..=9 => 1000,
        10..=12 => 2500,
        _ => 5000,
    })
}

/// Rebuilding the encoder is heavier still, so repeated short runs also back off.
fn rebuild_delay(short_runs: u32) -> Duration {
    Duration::from_millis((500u64 << short_runs.min(4)).min(5000))
}

fn duplication_error(error: windows::core::Error) -> CaptureErr {
    // An invalid acquire/release pair needs a fresh duplication, not a new encoder.
    let code = error.code();
    if is_capture_denied(code) {
        CaptureErr::ProtectedDenied(error)
    } else if code == DXGI_ERROR_ACCESS_LOST || code == DXGI_ERROR_INVALID_CALL {
        CaptureErr::AccessLost
    } else {
        CaptureErr::Fatal(error.into())
    }
}

// Some multi-display drivers lose Desktop Duplication continuously when GLFW
// presents at exactly the display bounds. One extra row below the screen keeps
// the desktop covered and lets DWM compose the frames. Never change game prefs.
struct MinecraftCapture {
    hwnd: HWND,
    pid: u32,
    original: RECT,
    applied: bool,
}

impl MinecraftCapture {
    fn try_enable(capture: &DxgiCapturer) -> Option<Self> {
        unsafe {
            let hwnd = GetForegroundWindow();
            let game = winutil::foreground_window()?;
            if !game.minecraft_java || hwnd != GetForegroundWindow() || IsIconic(hwnd).as_bool() {
                return None;
            }
            let mut original = RECT::default();
            GetWindowRect(hwnd, &mut original).ok()?;
            let mut guard = Self {
                hwnd,
                pid: game.pid,
                original,
                applied: false,
            };
            if !guard.owns_window()
                || original.left != capture.mon_left
                || original.top != capture.mon_top
                || original.right - original.left != capture.width as i32
                || original.bottom - original.top != capture.height as i32
            {
                return None;
            }
            guard.resize(1).ok()?;
            guard.applied = true;
            log::info!("Enabled Minecraft fullscreen capture compatibility");
            Some(guard)
        }
    }

    fn owns_window(&self) -> bool {
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(self.hwnd, Some(&mut pid));
            let style = GetWindowLongW(self.hwnd, GWL_STYLE) as u32;
            pid == self.pid && style & (WS_POPUP.0 | WS_CAPTION.0) == WS_POPUP.0
        }
    }

    fn resize(&self, extra: i32) -> windows::core::Result<()> {
        let r = self.original;
        unsafe {
            SetWindowPos(
                self.hwnd,
                None,
                0,
                0,
                r.right - r.left,
                r.bottom - r.top + extra,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS,
            )
        }
    }
}

impl Drop for MinecraftCapture {
    fn drop(&mut self) {
        // Never undo a user resize, monitor move, or switch to windowed mode.
        unsafe {
            if !self.applied || !self.owns_window() {
                return;
            }
            let mut expected = self.original;
            expected.bottom += 1;
            if IsIconic(self.hwnd).as_bool() {
                let mut wp = WINDOWPLACEMENT {
                    length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                    ..Default::default()
                };
                if GetWindowPlacement(self.hwnd, &mut wp).is_ok() && wp.rcNormalPosition == expected
                {
                    wp.rcNormalPosition = self.original;
                    wp.flags |= WPF_ASYNCWINDOWPLACEMENT;
                    let _ = SetWindowPlacement(self.hwnd, &wp);
                }
            } else {
                let mut current = RECT::default();
                if GetWindowRect(self.hwnd, &mut current).is_ok() && current == expected {
                    let _ = self.resize(0);
                }
            }
        }
    }
}

struct DxgiCapturer {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    output: IDXGIOutput1,
    display_name: [u16; 32],
    duplication: Option<IDXGIOutputDuplication>,
    last_loss: Option<Instant>,
    monitor: isize,
    wanted: (usize, String),
    latest_bgra: ID3D11Texture2D,
    /// Only exists while the captured display has HDR on.
    tone_map: Option<hdr::ToneMap>,
    desktop_revision: u64,
    mon_left: i32,
    mon_top: i32,
    width: u32,
    height: u32,
    refresh_hz: u32,
}

impl DxgiCapturer {
    fn duplicate(
        output: &IDXGIOutput1,
        device: &ID3D11Device,
    ) -> windows::core::Result<IDXGIOutputDuplication> {
        unsafe {
            // Windows' own HDR conversion blows out or washes out colors, so ask for the real ones.
            if hdr::is_on(output) {
                let real = output.cast::<IDXGIOutput5>().and_then(|out| {
                    out.DuplicateOutput1(device, 0, &[DXGI_FORMAT_R16G16B16A16_FLOAT])
                });
                match real {
                    Ok(dup) => return Ok(dup),
                    Err(e) => log::warn!("HDR colors unavailable, using Windows' conversion: {e}"),
                }
            }
            // Request the converter's exact format even when the game owns the display.
            output
                .cast::<IDXGIOutput5>()
                .and_then(|out| out.DuplicateOutput1(device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM]))
                .or_else(|_| output.DuplicateOutput(device))
        }
    }

    #[cfg(test)]
    fn new(monitor_index: usize) -> Result<Self> {
        Self::open(monitor_index, "").map_err(|e| match e {
            OpenCaptureErr::AccessDenied { error, .. } => error.into(),
            OpenCaptureErr::Other(err) => err,
        })
    }

    fn open(monitor_index: usize, id: &str) -> std::result::Result<Self, OpenCaptureErr> {
        let monitors = winutil::enumerate_monitors();
        let target_mon = monitors
            .iter()
            .find(|m| m.matches_capture(monitor_index, id))
            .context("Selected display disconnected. Reconnect it or choose another display.")
            .map_err(OpenCaptureErr::Other)?;

        let factory: IDXGIFactory1 =
            unsafe { CreateDXGIFactory1().map_err(|e| OpenCaptureErr::Other(e.into()))? };

        let mut chosen: Option<(IDXGIAdapter1, IDXGIOutput1, RECT, [u16; 32])> = None;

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
                let Ok(output1) = output.cast::<IDXGIOutput1>() else {
                    continue;
                };
                let r = desc.DesktopCoordinates;
                if desc.Monitor.0 as isize == target_mon.handle {
                    chosen = Some((adapter.clone(), output1, r, desc.DeviceName));
                    break;
                }
            }
            if chosen.is_some() {
                break;
            }
        }

        let (adapter, output1, rect, device_name) = chosen.ok_or_else(|| {
            OpenCaptureErr::Other(anyhow!("No active display output found for DXGI capture"))
        })?;

        let width = (rect.right - rect.left).max(1) as u32;
        let height = (rect.bottom - rect.top).max(1) as u32;

        let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        let mut device_opt: Option<ID3D11Device> = None;
        let mut context_opt: Option<ID3D11DeviceContext> = None;

        // Prefer VIDEO_SUPPORT so ID3D11VideoProcessor works; fall back to BGRA_SUPPORT if needed.
        let flags_primary = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
        let create_res = unsafe {
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                flags_primary,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device_opt),
                None,
                Some(&mut context_opt),
            )
        };
        if create_res.is_err() {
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
                .map_err(|e| OpenCaptureErr::Other(e.into()))?;
            }
        }

        let device = device_opt.ok_or_else(|| {
            OpenCaptureErr::Other(anyhow!("D3D11CreateDevice returned null device"))
        })?;
        let context = context_opt.ok_or_else(|| {
            OpenCaptureErr::Other(anyhow!("D3D11CreateDevice returned null context"))
        })?;

        if let Ok(mt) = context.cast::<ID3D11Multithread>() {
            unsafe {
                let _ = mt.SetMultithreadProtected(true);
            }
        }

        let duplication = Some(Self::duplicate(&output1, &device).map_err(|e| {
            if is_capture_denied(e.code()) {
                OpenCaptureErr::AccessDenied {
                    monitor: target_mon.handle,
                    error: e,
                }
            } else {
                OpenCaptureErr::Other(e.into())
            }
        })?);

        let latest_desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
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
        let mut latest_bgra = None;
        let readable = D3D11_TEXTURE2D_DESC {
            BindFlags: latest_desc.BindFlags
                | windows::Win32::Graphics::Direct3D11::D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..latest_desc
        };
        unsafe {
            if device
                .CreateTexture2D(&readable, None, Some(&mut latest_bgra))
                .is_err()
            {
                device
                    .CreateTexture2D(&latest_desc, None, Some(&mut latest_bgra))
                    .map_err(|e| OpenCaptureErr::Other(e.into()))?;
            }
        }
        let latest_bgra = latest_bgra.unwrap();

        Ok(Self {
            device,
            context,
            output: output1,
            display_name: device_name,
            duplication,
            last_loss: None,
            monitor: target_mon.handle,
            wanted: (monitor_index, id.to_owned()),
            latest_bgra,
            tone_map: None,
            desktop_revision: 0,
            mon_left: rect.left,
            mon_top: rect.top,
            width,
            height,
            refresh_hz: winutil::display_refresh_hz(&device_name),
        })
    }

    fn refresh_output(&mut self) -> Result<()> {
        // A mode switch can invalidate the factory's entire output snapshot.
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
        let mut i = 0;
        while let Ok(adapter) = unsafe { factory.EnumAdapters1(i) } {
            i += 1;
            let mut j = 0;
            while let Ok(output) = unsafe { adapter.EnumOutputs(j) } {
                j += 1;
                let Ok(desc) = (unsafe { output.GetDesc() }) else {
                    continue;
                };
                if desc.AttachedToDesktop.as_bool() && desc.DeviceName == self.display_name {
                    self.output = output.cast()?;
                    return Ok(());
                }
            }
        }
        anyhow::bail!("Selected display is unavailable")
    }

    /// Capture follows Windows' main display unless one display was chosen.
    fn main_display_moved(&self) -> bool {
        self.wanted.0 == 1 && self.wanted.1.is_empty() && winutil::main_monitor() != self.monitor
    }

    /// `stay` keeps an open manual recording on its display while that display still exists.
    fn reconnect(
        &mut self,
        stop: &AtomicBool,
        stay: bool,
        streak: u32,
    ) -> std::result::Result<(), ReconnectErr> {
        self.duplication = None;
        let repeated = self
            .last_loss
            .replace(Instant::now())
            .is_some_and(|last| last.elapsed() < Duration::from_secs(5));
        if repeated {
            // Avoid spinning while an exclusive game owns the display.
            sleep_interruptible(stop, reconnect_delay(streak));
            // Count stability from now, not from before the wait.
            self.last_loss = Some(Instant::now());
        }
        for _ in 0..12 {
            if stop.load(Ordering::Acquire) {
                return Ok(());
            }
            if self.refresh_output().is_err() {
                sleep_interruptible(stop, Duration::from_millis(100));
                continue;
            }
            let desc = unsafe {
                self.output
                    .GetDesc()
                    .map_err(|e| ReconnectErr::Other(e.into()))?
            };
            let rect = desc.DesktopCoordinates;
            if !desc.AttachedToDesktop.as_bool()
                || (rect.right - rect.left, rect.bottom - rect.top)
                    != (self.width as i32, self.height as i32)
            {
                return Err(ReconnectErr::Other(anyhow!(
                    "Monitor disconnected or resized"
                )));
            }
            // Windows can hand this output's name to another display, or move the main display.
            let monitors = winutil::enumerate_monitors();
            match monitors
                .iter()
                .find(|m| m.matches_capture(self.wanted.0, &self.wanted.1))
            {
                Some(m) if m.handle == desc.Monitor.0 as isize => {}
                Some(_) if stay && self.wanted.1.is_empty() => {}
                Some(_) => return Err(ReconnectErr::Other(anyhow!("Capture display changed"))),
                None => {
                    sleep_interruptible(stop, Duration::from_millis(100));
                    continue;
                }
            }
            self.monitor = desc.Monitor.0 as isize;
            self.mon_left = rect.left;
            self.mon_top = rect.top;
            match Self::duplicate(&self.output, &self.device) {
                Ok(dup) => {
                    self.duplication = Some(dup);
                    if !repeated {
                        log::info!("Desktop capture reconnected, retaining video");
                    }
                    return Ok(());
                }
                Err(e) if is_capture_denied(e.code()) => {
                    return Err(ReconnectErr::AccessDenied(e));
                }
                Err(_) => {}
            }
            sleep_interruptible(stop, Duration::from_millis(100));
        }
        Err(ReconnectErr::Other(anyhow!(
            "Monitor capture unavailable after retries"
        )))
    }

    fn poll_frame(&mut self, timeout_ms: u32) -> std::result::Result<bool, CaptureErr> {
        let duplication = self.duplication.as_ref().ok_or(CaptureErr::AccessLost)?;
        let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;

        let hr =
            unsafe { duplication.AcquireNextFrame(timeout_ms, &mut frame_info, &mut resource) };

        match hr {
            Ok(()) => {
                let copy_res = (|| -> Result<bool> {
                    // DXGI can wake solely for pointer motion. The cursor is drawn
                    // independently, so keep the desktop pixels we already have.
                    if self.desktop_revision != 0
                        && frame_info.LastPresentTime == 0
                        && frame_info.LastMouseUpdateTime != 0
                    {
                        return Ok(false);
                    }
                    let Some(res) = resource else {
                        return Ok(false);
                    };
                    let tex: ID3D11Texture2D = res.cast()?;
                    let mut desc = D3D11_TEXTURE2D_DESC::default();
                    unsafe { tex.GetDesc(&mut desc) };
                    if desc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT {
                        if self.tone_map.is_none() {
                            self.tone_map =
                                Some(hdr::ToneMap::new(&self.device, &self.latest_bgra)?);
                        }
                        let map = self.tone_map.as_mut().context("Missing HDR conversion")?;
                        let white = map.refresh_white(&self.display_name);
                        if let Some(white) = white {
                            log::info!(
                                "HDR display: saving normal colors, SDR white is {:.0} nits",
                                white * 80.
                            );
                        }
                        map.draw(&self.context, &tex, white)?;
                    } else {
                        self.tone_map = None;
                        unsafe { self.context.CopyResource(&self.latest_bgra, &tex) };
                    }
                    self.desktop_revision = self.desktop_revision.wrapping_add(1);
                    Ok(true)
                })();
                // A display transition can invalidate the acquired frame before release.
                unsafe { duplication.ReleaseFrame() }.map_err(duplication_error)?;
                copy_res.map_err(CaptureErr::Fatal)
            }
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => Ok(false),
            Err(e) => Err(duplication_error(e)),
        }
    }

    fn cursor_state(capture_cursor: bool) -> cursor::State {
        if !capture_cursor {
            return None;
        }
        let mut ci = CURSORINFO {
            cbSize: std::mem::size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetCursorInfo(&mut ci) }.is_err()
            || ci.flags.0 & CURSOR_SHOWING.0 == 0
            || ci.hCursor.is_invalid()
        {
            return None;
        }
        Some((ci.hCursor, ci.ptScreenPos.x, ci.ptScreenPos.y))
    }
}

// ============================================================================
// BGRA -> NV12 + Scaling (GPU ID3D11VideoProcessor with CPU fallback)
// ============================================================================

enum Nv12Frame {
    GpuTexture(ID3D11Texture2D),
    CpuBuffer(Vec<u8>),
}

struct GpuVideoProcessor {
    desktop_view: ID3D11VideoProcessorInputView,
    video_context: ID3D11VideoContext,
    processor: ID3D11VideoProcessor,
    nv12_pool: Vec<ID3D11Texture2D>,
    nv12_views: Vec<ID3D11VideoProcessorOutputView>,
    pool_idx: usize,
    /// Desktop revision and pointer shown by the newest pool surface.
    last_frame: Option<(u64, Option<cursor::Placed>, usize)>,
    nv12_staging: Option<ID3D11Texture2D>,
}

struct BgraToNv12 {
    src_w: u32,
    src_h: u32,
    out_w: u32,
    out_h: u32,
    fallback: Option<String>,
    cursor: cursor::Overlay,
    gpu: Option<GpuVideoProcessor>,
    bgra_staging: Option<ID3D11Texture2D>,
}

impl BgraToNv12 {
    fn new(capture: &DxgiCapturer, out_w: u32, out_h: u32) -> Result<Self> {
        let device = &capture.device;
        let (src_w, src_h) = (capture.width, capture.height);
        let (gpu, fallback) = match Self::try_init_gpu(capture, out_w, out_h) {
            Ok(gpu) => (Some(gpu), None),
            Err(e) => (None, Some(format!("GPU color conversion failed: {e:#}"))),
        };
        let bgra_staging = if gpu.is_none() {
            log::info!("D3D11 VideoProcessor unavailable; using CPU BGRA->NV12 fallback");
            let desc = D3D11_TEXTURE2D_DESC {
                Width: src_w,
                Height: src_h,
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
            let mut tex = None;
            unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex))? };
            tex
        } else {
            None
        };

        Ok(Self {
            src_w,
            src_h,
            out_w,
            out_h,
            cursor: Default::default(),
            gpu,
            fallback,
            bgra_staging,
        })
    }

    fn try_init_gpu(capture: &DxgiCapturer, out_w: u32, out_h: u32) -> Result<GpuVideoProcessor> {
        let device = &capture.device;
        let (src_w, src_h) = (capture.width, capture.height);
        let video_device: ID3D11VideoDevice = device.cast()?;
        let video_context: ID3D11VideoContext = capture.context.cast()?;

        let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputWidth: src_w,
            InputHeight: src_h,
            OutputWidth: out_w,
            OutputHeight: out_h,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            ..Default::default()
        };
        let enumerator = unsafe { video_device.CreateVideoProcessorEnumerator(&content_desc)? };
        let processor = unsafe { video_device.CreateVideoProcessor(&enumerator, 0)? };

        let src_rect = RECT {
            left: 0,
            top: 0,
            right: src_w as i32,
            bottom: src_h as i32,
        };
        let dst_rect = RECT {
            left: 0,
            top: 0,
            right: out_w as i32,
            bottom: out_h as i32,
        };
        unsafe {
            video_context.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&src_rect));
            video_context.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&dst_rect));
            video_context.VideoProcessorSetOutputTargetRect(&processor, true, Some(&dst_rect));
            // Full-range RGB in, BT.709 with 16-235 brightness out, which is what players expect.
            // Left unset, some drivers write 0-255 and dark areas play back as solid black.
            let color =
                |bits| windows::Win32::Graphics::Direct3D11::D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                    _bitfield: bits,
                };
            video_context.VideoProcessorSetStreamColorSpace(&processor, 0, &color(0));
            video_context.VideoProcessorSetOutputColorSpace(&processor, &color(1 << 2 | 1 << 4));
        }

        // Small pool of GPU NV12 textures so async HW encoders never race on an in-flight surface.
        let nv12_desc = D3D11_TEXTURE2D_DESC {
            Width: out_w,
            Height: out_h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };

        let mut nv12_pool = Vec::with_capacity(4);
        let mut nv12_views = Vec::with_capacity(4);
        for _ in 0..4 {
            let mut tex = None;
            unsafe { device.CreateTexture2D(&nv12_desc, None, Some(&mut tex))? };
            let tex = tex.unwrap();
            let mut view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0::default(),
            };
            view_desc.Anonymous.Texture2D.MipSlice = 0;
            let mut out_view = None;
            unsafe {
                video_device.CreateVideoProcessorOutputView(
                    &tex,
                    &enumerator,
                    &view_desc,
                    Some(&mut out_view),
                )?;
            }
            nv12_pool.push(tex);
            nv12_views.push(out_view.unwrap());
        }

        // The desktop texture lives for this entire capture session. Rebuild its view
        // only when the device or desktop duplication session is recreated.
        let desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0::default(),
        };
        let mut desktop_view = None;
        unsafe {
            video_device.CreateVideoProcessorInputView(
                &capture.latest_bgra,
                &enumerator,
                &desc,
                Some(&mut desktop_view),
            )?;
        }
        Ok(GpuVideoProcessor {
            desktop_view: desktop_view.context("Missing video processor input view")?,
            video_context,
            processor,
            nv12_pool,
            nv12_views,
            pool_idx: 0,
            last_frame: None,
            nv12_staging: None,
        })
    }

    fn uses_gpu_nv12(&self) -> bool {
        self.gpu.is_some()
    }

    fn convert(
        &mut self,
        capture: &DxgiCapturer,
        pointer: cursor::State,
        want_gpu_surface: bool,
    ) -> Result<Nv12Frame> {
        let placed = self.cursor.place(capture, pointer);
        if let Some(gpu) = self.gpu.as_ref() {
            // Reuse only the most recent, unmodified pool surface. The encoder
            // still receives a new sample and timestamp at every recording tick.
            if let Some((revision, shown, idx)) = gpu.last_frame {
                if want_gpu_surface && revision == capture.desktop_revision && shown == placed {
                    return Ok(Nv12Frame::GpuTexture(gpu.nv12_pool[idx].clone()));
                }
            }
        }
        let drawn = placed.filter(|&at| self.cursor.draw(capture, at));
        let frame = self.convert_desktop(capture, want_gpu_surface);
        if let Some(at) = drawn {
            self.cursor.restore(capture, at);
        }
        if let Some((_, shown, _)) = self.gpu.as_mut().and_then(|gpu| gpu.last_frame.as_mut()) {
            *shown = drawn;
        }
        frame
    }

    /// Convert the desktop image exactly as it is right now.
    fn convert_desktop(
        &mut self,
        capture: &DxgiCapturer,
        want_gpu_surface: bool,
    ) -> Result<Nv12Frame> {
        let context = &capture.context;
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.last_frame = None;
            let idx = gpu.pool_idx % gpu.nv12_pool.len();
            gpu.pool_idx = gpu.pool_idx.wrapping_add(1);

            let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: std::mem::ManuallyDrop::new(Some(gpu.desktop_view.clone())),
                ..Default::default()
            }];
            let blt_res = unsafe {
                gpu.video_context.VideoProcessorBlt(
                    &gpu.processor,
                    &gpu.nv12_views[idx],
                    0,
                    &streams,
                )
            };
            // Drop input view held inside ManuallyDrop
            unsafe {
                std::mem::ManuallyDrop::drop(&mut streams[0].pInputSurface);
            }
            blt_res?;

            if want_gpu_surface {
                gpu.last_frame = Some((capture.desktop_revision, None, idx));
                return Ok(Nv12Frame::GpuTexture(gpu.nv12_pool[idx].clone()));
            }

            // Copy GPU NV12 texture to CPU staging buffer (for software MFT)
            unsafe {
                // Direct D3D11 encoding never needs a CPU-readable copy.
                if gpu.nv12_staging.is_none() {
                    let mut desc = D3D11_TEXTURE2D_DESC::default();
                    gpu.nv12_pool[idx].GetDesc(&mut desc);
                    desc.Usage = D3D11_USAGE_STAGING;
                    desc.BindFlags = 0;
                    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                    capture
                        .device
                        .CreateTexture2D(&desc, None, Some(&mut gpu.nv12_staging))?;
                }
                let staging = gpu
                    .nv12_staging
                    .as_ref()
                    .context("Missing NV12 staging texture")?;
                context.CopyResource(staging, &gpu.nv12_pool[idx]);
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
                let pitch = mapped.RowPitch as usize;
                let w = self.out_w as usize;
                let h = self.out_h as usize;
                let uv_h = h / 2;
                let mut buf = vec![0u8; w * h + w * uv_h];
                let src = mapped.pData as *const u8;
                for y in 0..h {
                    std::ptr::copy_nonoverlapping(
                        src.add(y * pitch),
                        buf.as_mut_ptr().add(y * w),
                        w,
                    );
                }
                let uv_src = src.add(h * pitch);
                let uv_dst = buf.as_mut_ptr().add(w * h);
                for y in 0..uv_h {
                    std::ptr::copy_nonoverlapping(uv_src.add(y * pitch), uv_dst.add(y * w), w);
                }
                context.Unmap(staging, 0);
                return Ok(Nv12Frame::CpuBuffer(buf));
            }
        }

        // CPU fallback: map BGRA staging texture and convert + nearest-scale to NV12
        let staging = self
            .bgra_staging
            .as_ref()
            .ok_or_else(|| anyhow!("No BGRA staging texture available"))?;
        unsafe {
            context.CopyResource(staging, &capture.latest_bgra);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let pitch = mapped.RowPitch as usize;
            let src =
                std::slice::from_raw_parts(mapped.pData as *const u8, pitch * self.src_h as usize);
            let nv12 = bgra_to_nv12_cpu(
                src,
                pitch,
                self.src_w as usize,
                self.src_h as usize,
                self.out_w as usize,
                self.out_h as usize,
            );
            context.Unmap(staging, 0);
            Ok(Nv12Frame::CpuBuffer(nv12))
        }
    }
}

/// Pure-CPU BGRA -> NV12 converter with aspect-preserving scaling (BT.709 limited range).
fn bgra_to_nv12_cpu(
    bgra: &[u8],
    pitch: usize,
    src_w: usize,
    src_h: usize,
    out_w: usize,
    out_h: usize,
) -> Vec<u8> {
    let mut nv12 = vec![0u8; out_w * out_h * 3 / 2];
    let (y_plane, uv_plane) = nv12.split_at_mut(out_w * out_h);

    for dy in 0..out_h {
        let sy = (dy * src_h / out_h).min(src_h - 1);
        let row = &bgra[sy * pitch..];
        let y_row = &mut y_plane[dy * out_w..(dy + 1) * out_w];
        for dx in 0..out_w {
            let sx = (dx * src_w / out_w).min(src_w - 1);
            let p = sx * 4;
            let b = row[p] as i32;
            let g = row[p + 1] as i32;
            let r = row[p + 2] as i32;
            let y = ((47 * r + 157 * g + 16 * b + 128) >> 8) + 16;
            y_row[dx] = y.clamp(16, 235) as u8;
        }
    }

    for dy in (0..out_h).step_by(2) {
        let sy = (dy * src_h / out_h).min(src_h - 1);
        let row = &bgra[sy * pitch..];
        let uv_row = &mut uv_plane[(dy / 2) * out_w..(dy / 2 + 1) * out_w];
        for dx in (0..out_w).step_by(2) {
            let sx = (dx * src_w / out_w).min(src_w - 1);
            let p = sx * 4;
            let b = row[p] as i32;
            let g = row[p + 1] as i32;
            let r = row[p + 2] as i32;
            let u = ((-26 * r - 86 * g + 112 * b + 128) >> 8) + 128;
            let v = ((112 * r - 102 * g - 10 * b + 128) >> 8) + 128;
            uv_row[dx] = u.clamp(16, 240) as u8;
            uv_row[dx + 1] = v.clamp(16, 240) as u8;
        }
    }
    nv12
}

// ============================================================================
// Media Foundation Video Encoder (H.264 / HEVC / AV1 Hardware + H.264 Software)
// ============================================================================

type EncodedOut = (f64, f64, bool, Vec<u8>, Option<Vec<u8>>);

struct MfVideoEncoder {
    mft: IMFTransform,
    activate: IMFActivate,
    event_gen: Option<IMFMediaEventGenerator>,
    _dxgi_mgr: Option<IMFDXGIDeviceManager>,
    codec: VideoCodec,
    is_hardware: bool,
    fallback: Option<String>,
    is_async: bool,
    uses_d3d11_input: bool,
    provides_samples: bool,
    output_buf_size: u32,
    pending_inputs: usize,
    shut_down: bool,
    name: String,
    sps_pps: Vec<u8>,
    user_data: Vec<u8>,
    frame_dur_secs: f64,
}

impl MfVideoEncoder {
    fn new(
        codec: VideoCodec,
        device: &ID3D11Device,
        allow_d3d11: bool,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
    ) -> Result<Self> {
        // 1. Try hardware encoder first (NVENC / AMF / Intel QSV)
        let failure = match Self::try_create(
            codec,
            Some(device),
            allow_d3d11,
            true,
            width,
            height,
            fps,
            bitrate_bps,
        ) {
            Ok(enc) => return Ok(enc),
            Err(e) => format!("Hardware {} unavailable: {e:#}", codec.display_name()),
        };
        // 2. Only fall back to software for H.264 (software AV1/HEVC is too heavy for live gaming)
        if codec == VideoCodec::H264 {
            let mut enc = Self::try_create(
                VideoCodec::H264,
                None,
                false,
                false,
                width,
                height,
                fps,
                bitrate_bps,
            )
            .with_context(|| failure.clone())?;
            enc.fallback = Some(failure);
            return Ok(enc);
        }
        Err(anyhow!(failure))
    }

    fn new_software_h264(width: u32, height: u32, fps: u32, bitrate_bps: u32) -> Result<Self> {
        Self::try_create(
            VideoCodec::H264,
            None,
            false,
            false,
            width,
            height,
            fps,
            bitrate_bps,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn try_create(
        codec: VideoCodec,
        device: Option<&ID3D11Device>,
        allow_d3d11: bool,
        hardware: bool,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
    ) -> Result<Self> {
        let out_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: codec.mf_subtype(),
        };
        let flags = if hardware {
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER
        } else {
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER
        };

        let mut activates_ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        unsafe {
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                flags,
                None,
                Some(&out_info),
                &mut activates_ptr,
                &mut count,
            )?;
        }

        let mut activates = Vec::new();
        if !activates_ptr.is_null() && count > 0 {
            unsafe {
                // Take ownership of each IMFActivate from the CoTaskMem array without extra AddRef,
                // so every COM pointer is properly released when dropped.
                for i in 0..(count as usize) {
                    if let Some(a) = std::ptr::read(activates_ptr.add(i)) {
                        activates.push(a);
                    }
                }
                CoTaskMemFree(Some(activates_ptr as *const _));
            }
        }

        if activates.is_empty() {
            return Err(anyhow!(
                "No {} {} encoder MFT found",
                if hardware { "hardware" } else { "software" },
                codec.display_name()
            ));
        }

        let mut last_err = anyhow!("No matching {} MFT succeeded", codec.display_name());
        for act in activates {
            let friendly = get_activate_friendly_name(&act).unwrap_or_else(|| {
                if hardware {
                    format!("Hardware {}", codec.display_name())
                } else {
                    format!("Software {}", codec.display_name())
                }
            });
            match Self::init_activate(
                codec,
                &act,
                friendly,
                device,
                allow_d3d11,
                hardware,
                width,
                height,
                fps,
                bitrate_bps,
            ) {
                Ok(enc) => return Ok(enc),
                Err(e) => {
                    log::debug!(
                        "Skipping {} MFT encoder candidate: {e:#}",
                        codec.display_name()
                    );
                    last_err = e;
                }
            }
        }
        Err(last_err)
    }

    #[allow(clippy::too_many_arguments)]
    fn init_activate(
        codec: VideoCodec,
        act: &IMFActivate,
        friendly: String,
        device: Option<&ID3D11Device>,
        allow_d3d11: bool,
        hardware: bool,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
    ) -> Result<Self> {
        let mft: IMFTransform = unsafe { act.ActivateObject()? };

        let init_res = (|| -> Result<Self> {
            let mut is_async = false;
            let mut d3d11_aware = false;
            if let Ok(attrs) = unsafe { mft.GetAttributes() } {
                if unsafe { attrs.GetUINT32(&MF_TRANSFORM_ASYNC) }.unwrap_or(0) != 0 {
                    is_async = true;
                    unsafe {
                        attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
                    }
                }
                d3d11_aware = unsafe { attrs.GetUINT32(&MF_SA_D3D11_AWARE) }.unwrap_or(0) != 0;
            }

            let mut dxgi_mgr: Option<IMFDXGIDeviceManager> = None;
            let mut uses_d3d11_input = false;
            if hardware && allow_d3d11 && d3d11_aware {
                if let Some(dev) = device {
                    let mut reset_token = 0u32;
                    let mut mgr_opt: Option<IMFDXGIDeviceManager> = None;
                    if unsafe { MFCreateDXGIDeviceManager(&mut reset_token, &mut mgr_opt) }.is_ok()
                    {
                        if let Some(mgr) = mgr_opt {
                            if unsafe { mgr.ResetDevice(dev, reset_token) }.is_ok() {
                                let raw = mgr.as_raw() as usize;
                                if unsafe { mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, raw) }
                                    .is_ok()
                                {
                                    dxgi_mgr = Some(mgr);
                                    uses_d3d11_input = true;
                                }
                            }
                        }
                    }
                }
            }

            // Configure ICodecAPI properties (best-effort across vendors)
            if let Ok(codec_api) = mft.cast::<ICodecAPI>() {
                set_codec_u32(
                    &codec_api,
                    &CODECAPI_AVEncCommonRateControlMode,
                    eAVEncCommonRateControlMode_UnconstrainedVBR.0 as u32,
                );
                set_codec_u32(&codec_api, &CODECAPI_AVEncCommonMeanBitRate, bitrate_bps);
                set_codec_u32(&codec_api, &CODECAPI_AVEncMPVGOPSize, fps.max(1));
                set_codec_u32(&codec_api, &CODECAPI_AVEncMPVDefaultBPictureCount, 0);
                set_codec_bool(&codec_api, &CODECAPI_AVEncCommonLowLatency, true);
            }

            // Output type MUST be set before input type on MF video encoders
            let out_type =
                make_video_media_type(codec, width, height, fps, bitrate_bps, None, None, true)?;
            if unsafe { mft.SetOutputType(0, &out_type, 0) }.is_err() {
                let fallback_out = make_video_media_type(
                    codec,
                    width,
                    height,
                    fps,
                    bitrate_bps,
                    None,
                    None,
                    false,
                )?;
                unsafe {
                    mft.SetOutputType(0, &fallback_out, 0)
                        .with_context(|| format!("SetOutputType({})", codec.display_name()))?;
                }
            }

            // Input type: NV12
            let in_type = make_nv12_media_type(width, height, fps)?;
            unsafe {
                mft.SetInputType(0, &in_type, 0)
                    .context("SetInputType(NV12)")?;
            }

            // Read back sequence header / user data if exposed immediately
            let mut sps_pps = Vec::new();
            let mut user_data = Vec::new();
            if let Ok(cur_out) = unsafe { mft.GetOutputCurrentType(0) } {
                if let Some(blob) = get_blob(&cur_out, &MF_MT_MPEG_SEQUENCE_HEADER) {
                    sps_pps = blob;
                }
                if let Some(blob) = get_blob(&cur_out, &MF_MT_USER_DATA) {
                    user_data = blob;
                }
            }

            let stream_info = unsafe { mft.GetOutputStreamInfo(0)? };
            let provides_samples =
                (stream_info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
            let output_buf_size = stream_info.cbSize.max(512 * 1024);

            let event_gen = if is_async {
                Some(mft.cast::<IMFMediaEventGenerator>()?)
            } else {
                None
            };

            unsafe {
                mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
                mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            }

            let tag = if hardware { "Hardware" } else { "Software" };
            let name = format!("{} ({})", friendly, tag);

            Ok(Self {
                mft: mft.clone(),
                activate: act.clone(),
                event_gen,
                _dxgi_mgr: dxgi_mgr,
                codec,
                is_hardware: hardware,
                fallback: if hardware && allow_d3d11 && !uses_d3d11_input {
                    Some(
                        if d3d11_aware {
                            "D3D11 device manager setup failed"
                        } else {
                            "encoder does not advertise D3D11 input"
                        }
                        .into(),
                    )
                } else {
                    None
                },
                is_async,
                uses_d3d11_input,
                provides_samples,
                output_buf_size,
                pending_inputs: 0,
                shut_down: false,
                name,
                sps_pps,
                user_data,
                frame_dur_secs: 1.0 / (fps.max(1) as f64),
            })
        })();

        if init_res.is_err() {
            shutdown_mft(&mft, act, true);
        }
        init_res
    }

    fn make_input_sample(
        &self,
        frame: Nv12Frame,
        pts_secs: f64,
        dur_secs: f64,
    ) -> Result<IMFSample> {
        let sample: IMFSample = unsafe { MFCreateSample()? };
        match frame {
            Nv12Frame::GpuTexture(tex) => {
                let buf: IMFMediaBuffer =
                    unsafe { MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, &tex, 0, false)? };
                // Set current length for MF DXGI buffer if supported
                if let Ok(b2d) = buf.cast::<windows::Win32::Media::MediaFoundation::IMF2DBuffer>() {
                    if let Ok(len) = unsafe { b2d.GetContiguousLength() } {
                        unsafe {
                            let _ = buf.SetCurrentLength(len);
                        }
                    }
                }
                unsafe { sample.AddBuffer(&buf)? };
            }
            Nv12Frame::CpuBuffer(bytes) => {
                let buf: IMFMediaBuffer = unsafe { MFCreateMemoryBuffer(bytes.len() as u32)? };
                unsafe {
                    let mut ptr = std::ptr::null_mut();
                    buf.Lock(&mut ptr, None, None)?;
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
                    buf.Unlock()?;
                    buf.SetCurrentLength(bytes.len() as u32)?;
                    sample.AddBuffer(&buf)?;
                }
            }
        }
        unsafe {
            sample.SetSampleTime((pts_secs * HNS_PER_SEC).round() as i64)?;
            sample.SetSampleDuration((dur_secs * HNS_PER_SEC).round().max(1.0) as i64)?;
        }
        Ok(sample)
    }

    fn encode_frame(
        &mut self,
        frame: Nv12Frame,
        pts_secs: f64,
        dur_secs: f64,
        stop: &AtomicBool,
    ) -> Result<Vec<EncodedOut>> {
        let sample = self.make_input_sample(frame, pts_secs, dur_secs)?;
        let mut out = Vec::new();

        if self.is_async {
            // Poll events until encoder asks for input (processing any outputs along the way)
            let deadline = Instant::now() + Duration::from_millis(500);
            while self.pending_inputs == 0 && !stop.load(Ordering::Acquire) {
                let progressed = self.poll_async_events(&mut out)?;
                if self.pending_inputs > 0 {
                    break;
                }
                if Instant::now() >= deadline {
                    return Err(anyhow!(
                        "Timed out waiting for the video encoder to accept a frame"
                    ));
                }
                if !progressed {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            if self.pending_inputs == 0 {
                return Ok(out);
            }
            self.pending_inputs -= 1;
            unsafe {
                self.mft.ProcessInput(0, &sample, 0)?;
            }
            // Drain any immediately available events/outputs
            let _ = self.poll_async_events(&mut out)?;
        } else {
            // Synchronous MFT
            match unsafe { self.mft.ProcessInput(0, &sample, 0) } {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_NOTACCEPTING => {
                    self.drain_sync_outputs(&mut out)?;
                    unsafe {
                        self.mft.ProcessInput(0, &sample, 0)?;
                    }
                }
                Err(e) => return Err(e.into()),
            }
            self.drain_sync_outputs(&mut out)?;
        }

        Ok(out)
    }

    fn poll_async_events(&mut self, out: &mut Vec<EncodedOut>) -> Result<bool> {
        let Some(gen) = self.event_gen.clone() else {
            return Ok(false);
        };
        let mut any = false;
        loop {
            match unsafe { gen.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(ev) => {
                    any = true;
                    let ev_type = unsafe { ev.GetType()? };
                    if ev_type == METransformNeedInput.0 as u32 {
                        self.pending_inputs += 1;
                    } else if ev_type == METransformHaveOutput.0 as u32 {
                        if let Some(pkt) = self.read_one_output()? {
                            out.push(pkt);
                        }
                    }
                }
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => break,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(any)
    }

    fn drain_sync_outputs(&mut self, out: &mut Vec<EncodedOut>) -> Result<()> {
        loop {
            match self.read_one_output() {
                Ok(Some(pkt)) => out.push(pkt),
                Ok(None) => break,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn read_one_output(&mut self) -> Result<Option<EncodedOut>> {
        let prealloc = if !self.provides_samples {
            let s: IMFSample = unsafe { MFCreateSample()? };
            let b: IMFMediaBuffer = unsafe { MFCreateMemoryBuffer(self.output_buf_size)? };
            unsafe { s.AddBuffer(&b)? };
            Some(s)
        } else {
            None
        };

        let mut out_buf = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: std::mem::ManuallyDrop::new(prealloc),
            dwStatus: 0,
            pEvents: std::mem::ManuallyDrop::new(None),
        }];
        let mut status = 0u32;

        let res = unsafe { self.mft.ProcessOutput(0, &mut out_buf, &mut status) };

        // Always take ownership out of ManuallyDrop to avoid leaks
        let sample_opt = unsafe { std::mem::ManuallyDrop::take(&mut out_buf[0].pSample) };
        let _events_opt = unsafe { std::mem::ManuallyDrop::take(&mut out_buf[0].pEvents) };

        match res {
            Ok(()) => {
                let Some(sample) = sample_opt else {
                    return Ok(None);
                };
                let pts_hns = unsafe { sample.GetSampleTime() }.unwrap_or(0);
                let dur_hns = unsafe { sample.GetSampleDuration() }.unwrap_or(0);
                let clean_pt =
                    unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint) }.unwrap_or(0) != 0;

                let buf: IMFMediaBuffer = unsafe { sample.ConvertToContiguousBuffer()? };
                let bytes = unsafe {
                    let mut ptr = std::ptr::null_mut();
                    let mut cur_len = 0u32;
                    buf.Lock(&mut ptr, None, Some(&mut cur_len))?;
                    let v = std::slice::from_raw_parts(ptr, cur_len as usize).to_vec();
                    buf.Unlock()?;
                    v
                };
                if bytes.is_empty() {
                    return Ok(None);
                }

                let (is_idr, sps_pps_opt) = inspect_encoded_packet(self.codec, &bytes);
                if let Some(ref sp) = sps_pps_opt {
                    self.sps_pps = sp.clone();
                }
                let is_kf = clean_pt || is_idr;
                let pts_secs = (pts_hns as f64) / HNS_PER_SEC;
                let dur_secs = if dur_hns > 0 {
                    (dur_hns as f64) / HNS_PER_SEC
                } else {
                    self.frame_dur_secs
                };

                Ok(Some((pts_secs, dur_secs, is_kf, bytes, sps_pps_opt)))
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(None),
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                if let Ok(new_out) = unsafe { self.mft.GetOutputAvailableType(0, 0) } {
                    unsafe {
                        let _ = self.mft.SetOutputType(0, &new_out, 0);
                    }
                    if let Some(blob) = get_blob(&new_out, &MF_MT_MPEG_SEQUENCE_HEADER) {
                        self.sps_pps = blob;
                    }
                    if let Some(blob) = get_blob(&new_out, &MF_MT_USER_DATA) {
                        self.user_data = blob;
                    }
                }
                if let Ok(info) = unsafe { self.mft.GetOutputStreamInfo(0) } {
                    self.provides_samples =
                        (info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
                    self.output_buf_size = info.cbSize.max(512 * 1024);
                }
                Ok(None)
            }
            Err(e) => Err(e.into()),
        }
    }

    fn shutdown(&mut self) {
        if self.shut_down {
            return;
        }
        self.shut_down = true;
        self.event_gen = None;
        shutdown_mft(&self.mft, &self.activate, self.uses_d3d11_input);
        self._dxgi_mgr = None;
    }
}

impl Drop for MfVideoEncoder {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Properly shut down an activated Media Foundation transform (critical for async/hardware MFTs
/// like NVIDIA NVENC and the inbox async H.264 MFT, which otherwise hold internal COM reference
/// cycles and leak GPU encoder sessions, worker threads, and D3D11/RAM allocations on every restart).
fn shutdown_mft(mft: &IMFTransform, activate: &IMFActivate, detach_d3d: bool) {
    unsafe {
        let _ = mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
        let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
        let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
        if detach_d3d {
            let _ = mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, 0);
        }
        if let Ok(sd) = mft.cast::<IMFShutdown>() {
            let _ = sd.Shutdown();
        }
        let _ = activate.ShutdownObject();
    }
    release_later(mft.clone(), activate.clone());
}

/// Keep a stopped encoder in memory a little longer. NVIDIA's encoder can still be running a
/// background callback after it shuts down, and freeing it then crashes the whole app.
fn release_later(mft: IMFTransform, activate: IMFActivate) {
    struct Retired(
        #[allow(dead_code)] IMFTransform,
        #[allow(dead_code)] IMFActivate,
    );
    // SAFETY: Media Foundation transforms are free-threaded, and only the final release happens there.
    unsafe impl Send for Retired {}
    // If the thread can't start, leaking one encoder is better than crashing.
    let retired = std::mem::ManuallyDrop::new(Retired(mft, activate));
    let _ = std::thread::Builder::new()
        .name("clip-it-encoder-release".into())
        .spawn(move || {
            let retired = retired;
            std::thread::sleep(Duration::from_secs(5));
            let _com = com_init_mta();
            drop(std::mem::ManuallyDrop::into_inner(retired));
        });
}

fn set_codec_u32(api: &ICodecAPI, key: &GUID, val: u32) {
    let v = VARIANT::from(val);
    unsafe {
        let _ = api.SetValue(key, &v);
    }
}

fn set_codec_bool(api: &ICodecAPI, key: &GUID, val: bool) {
    let v = VARIANT::from(val);
    unsafe {
        let _ = api.SetValue(key, &v);
    }
}

fn get_activate_friendly_name(act: &IMFActivate) -> Option<String> {
    use windows::Win32::Media::MediaFoundation::MFT_FRIENDLY_NAME_Attribute;
    let len = unsafe { act.GetStringLength(&MFT_FRIENDLY_NAME_Attribute).ok()? };
    let mut buf = vec![0u16; (len as usize) + 1];
    unsafe {
        act.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut buf, None)
            .ok()?;
    }
    let s = String::from_utf16_lossy(&buf[..len as usize]);
    if s.trim().is_empty() {
        None
    } else {
        Some(s)
    }
}

fn get_blob(attrs: &IMFMediaType, key: &GUID) -> Option<Vec<u8>> {
    let size = unsafe { attrs.GetBlobSize(key).ok()? } as usize;
    if size == 0 {
        return None;
    }
    let mut buf = vec![0u8; size];
    unsafe { attrs.GetBlob(key, &mut buf, None).ok()? };
    Some(buf)
}

#[allow(clippy::too_many_arguments)]
fn make_video_media_type(
    codec: VideoCodec,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u32,
    sps_pps: Option<&[u8]>,
    user_data: Option<&[u8]>,
    include_profile: bool,
) -> Result<IMFMediaType> {
    let mt: IMFMediaType = unsafe { MFCreateMediaType()? };
    unsafe {
        mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        mt.SetGUID(&MF_MT_SUBTYPE, &codec.mf_subtype())?;
        mt.SetUINT32(&MF_MT_AVG_BITRATE, bitrate_bps)?;
        mt.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        mt.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))?;
        mt.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps.max(1), 1))?;
        mt.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))?;
        if include_profile {
            match codec {
                VideoCodec::H264 => {
                    mt.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32)?;
                }
                VideoCodec::Hevc => {
                    mt.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH265VProfile_Main_420_8.0 as u32)?;
                }
                VideoCodec::Av1 => {}
            }
        }
        if let Some(blob) = sps_pps {
            if !blob.is_empty() {
                let _ = mt.SetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, blob);
            }
        }
        if let Some(blob) = user_data {
            if !blob.is_empty() {
                let _ = mt.SetBlob(&MF_MT_USER_DATA, blob);
            }
        }
    }
    Ok(mt)
}

fn make_nv12_media_type(width: u32, height: u32, fps: u32) -> Result<IMFMediaType> {
    let mt: IMFMediaType = unsafe { MFCreateMediaType()? };
    unsafe {
        mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        mt.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        mt.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))?;
        mt.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps.max(1), 1))?;
        mt.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))?;
    }
    Ok(mt)
}

// ============================================================================
// MP4 Muxing via IMFSinkWriter (H.264 Passthrough + PCM -> AAC)
// ============================================================================

// Create, feed and finalize on one worker thread. The COM guard must outlive the writer.
struct Mp4Writer {
    writer: IMFSinkWriter,
    video_stream: u32,
    audio_stream: Option<u32>,
    meta: StreamMeta,
    origin: f64,
    last_video_hns: i64,
    default_v_dur: i64,
    audio_frames: u64,
    reader: spill::Reader,
    _com: ComMtaGuard,
}

impl Mp4Writer {
    fn open(tmp_path: &Path, meta: &StreamMeta, origin: f64, with_audio: bool) -> Result<Self> {
        let _com = com_init_mta();
        ensure_mf_started();

        let mut attrs_opt: Option<IMFAttributes> = None;
        unsafe { MFCreateAttributes(&mut attrs_opt, 3)? };
        let attrs = attrs_opt.unwrap();
        unsafe {
            attrs.SetUINT32(&MF_READWRITE_DISABLE_CONVERTERS, 0)?;
            attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
            attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
        }

        let url = HSTRING::from(tmp_path.as_os_str());
        let writer: IMFSinkWriter = unsafe {
            MFCreateSinkWriterFromURL(PCWSTR(url.as_ptr()), None, &attrs)
                .with_context(|| format!("MFCreateSinkWriterFromURL({})", tmp_path.display()))?
        };

        // Resolve sequence headers / codec user data from stream metadata
        let sps_pps = if !meta.sps_pps.is_empty() {
            Some(meta.sps_pps.as_slice())
        } else {
            None
        };
        let user_data = if !meta.user_data.is_empty() {
            Some(meta.user_data.as_slice())
        } else {
            None
        };

        let video_type = make_video_media_type(
            meta.codec,
            meta.width,
            meta.height,
            meta.fps,
            meta.bitrate_bps,
            sps_pps,
            user_data,
            true,
        )?;
        let (video_stream, video_type) = match unsafe { writer.AddStream(&video_type) } {
            Ok(idx) => (idx, video_type),
            Err(_) => {
                let fallback_type = make_video_media_type(
                    meta.codec,
                    meta.width,
                    meta.height,
                    meta.fps,
                    meta.bitrate_bps,
                    sps_pps,
                    user_data,
                    false,
                )?;
                let idx = unsafe {
                    writer.AddStream(&fallback_type).with_context(|| {
                        format!("SinkWriter AddStream({})", meta.codec.display_name())
                    })?
                };
                (idx, fallback_type)
            }
        };
        unsafe {
            writer
                .SetInputMediaType(video_stream, &video_type, None)
                .with_context(|| {
                    format!(
                        "SinkWriter SetInputMediaType({} passthrough)",
                        meta.codec.display_name()
                    )
                })?;
        }

        // Add AAC audio stream if we have audio PCM
        let audio_stream: Option<u32> = if with_audio {
            let out_aac: IMFMediaType = unsafe { MFCreateMediaType()? };
            unsafe {
                out_aac.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                out_aac.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
                out_aac.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                out_aac.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SR)?;
                out_aac.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS as u32)?;
                out_aac.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000)?; // 192 kbps
                out_aac.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
                out_aac.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0x29)?;
            }

            let in_pcm: IMFMediaType = unsafe { MFCreateMediaType()? };
            let block_align = (CHANNELS * 2) as u32;
            unsafe {
                in_pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                in_pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
                in_pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                in_pcm.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SR)?;
                in_pcm.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS as u32)?;
                in_pcm.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align)?;
                in_pcm.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, SR * block_align)?;
            }

            let idx = unsafe {
                writer
                    .AddStream(&out_aac)
                    .context("SinkWriter AddStream(AAC)")?
            };
            unsafe {
                writer
                    .SetInputMediaType(idx, &in_pcm, None)
                    .context("SinkWriter SetInputMediaType(PCM)")?;
            }
            Some(idx)
        } else {
            None
        };

        unsafe {
            writer.BeginWriting().context("SinkWriter BeginWriting")?;
        }

        Ok(Self {
            writer,
            video_stream,
            audio_stream,
            meta: meta.clone(),
            origin,
            last_video_hns: -1,
            default_v_dur: (HNS_PER_SEC / f64::from(meta.fps.max(1))).round() as i64,
            audio_frames: 0,
            reader: spill::Reader::default(),
            _com,
        })
    }

    fn video_time(&self, pkt: &EncodedPacket) -> i64 {
        let raw = ((pkt.pts_secs - self.origin) * HNS_PER_SEC).round() as i64;
        raw.max(self.last_video_hns + 1).max(0)
    }

    fn write_video(&mut self, pkt: &EncodedPacket) -> Result<()> {
        anyhow::ensure!(
            pkt.gen == self.meta.gen,
            "Video stream changed during recording"
        );
        let hns = self.video_time(pkt);
        let data = self.reader.read(&pkt.data)?;
        let writer = &self.writer;
        let video_stream = self.video_stream;
        let meta = &self.meta;
        // Ensure the very first keyframe carries Annex-B headers inline if missing (H.264 / HEVC)
        let mut prepend_header = false;
        if self.last_video_hns < 0 && meta.codec != VideoCodec::Av1 && !meta.sps_pps.is_empty() {
            let (_, existing_sp) = inspect_encoded_packet(meta.codec, data);
            if existing_sp.is_none() {
                prepend_header = true;
            }
        }
        let total_len = data.len()
            + if prepend_header {
                meta.sps_pps.len()
            } else {
                0
            };
        let buf: IMFMediaBuffer = unsafe { MFCreateMemoryBuffer(total_len as u32)? };
        unsafe {
            let mut ptr = std::ptr::null_mut();
            buf.Lock(&mut ptr, None, None)?;
            if prepend_header {
                std::ptr::copy_nonoverlapping(meta.sps_pps.as_ptr(), ptr, meta.sps_pps.len());
                std::ptr::copy_nonoverlapping(
                    data.as_ptr(),
                    ptr.add(meta.sps_pps.len()),
                    data.len(),
                );
            } else {
                std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
            }
            buf.Unlock()?;
            buf.SetCurrentLength(total_len as u32)?;
        }

        let sample: IMFSample = unsafe { MFCreateSample()? };
        let dur_hns = ((pkt.duration_secs * HNS_PER_SEC).round() as i64).max(self.default_v_dur);
        unsafe {
            sample.AddBuffer(&buf)?;
            sample.SetSampleTime(hns)?;
            sample.SetSampleDuration(dur_hns)?;
            if pkt.is_keyframe {
                let _ = sample.SetUINT32(&MFSampleExtension_CleanPoint, 1);
            }
            writer
                .WriteSample(video_stream, &sample)
                .context("SinkWriter WriteSample(video)")?;
        }
        self.last_video_hns = hns;
        Ok(())
    }

    fn audio_time(frames: u64) -> i64 {
        (frames * 10_000_000 / u64::from(SR)) as i64
    }

    fn write_audio(&mut self, sample_slice: &[i16]) -> Result<()> {
        let a_stream = self.audio_stream.context("No audio stream")?;
        anyhow::ensure!(sample_slice.len() % CHANNELS == 0, "Incomplete PCM frame");
        if sample_slice.is_empty() {
            return Ok(());
        }
        let writer = &self.writer;
        let end = self.audio_frames + (sample_slice.len() / CHANNELS) as u64;
        let hns = Self::audio_time(self.audio_frames);
        let end_hns = Self::audio_time(end);
        let byte_len = u32::try_from(std::mem::size_of_val(sample_slice))
            .context("PCM block exceeds Media Foundation buffer size")?;

        let buf: IMFMediaBuffer = unsafe { MFCreateMemoryBuffer(byte_len)? };
        unsafe {
            let mut ptr = std::ptr::null_mut();
            buf.Lock(&mut ptr, None, None)?;
            std::ptr::copy_nonoverlapping(
                sample_slice.as_ptr() as *const u8,
                ptr,
                byte_len as usize,
            );
            buf.Unlock()?;
            buf.SetCurrentLength(byte_len)?;
        }

        let dur_hns = end_hns - hns;
        let sample: IMFSample = unsafe { MFCreateSample()? };
        unsafe {
            sample.AddBuffer(&buf)?;
            sample.SetSampleTime(hns)?;
            sample.SetSampleDuration(dur_hns.max(1))?;
            writer
                .WriteSample(a_stream, &sample)
                .context("SinkWriter WriteSample(audio)")?;
        }
        self.audio_frames = end;
        Ok(())
    }

    /// Video read back from the drive would otherwise pile up in memory faster than it is written.
    /// Returns false when waiting doesn't help, so a save can never get stuck here.
    fn wait_for_queue(&self) -> bool {
        let queued = || {
            let mut stats = MF_SINK_WRITER_STATISTICS {
                cb: std::mem::size_of::<MF_SINK_WRITER_STATISTICS>() as u32,
                ..Default::default()
            };
            unsafe { self.writer.GetStatistics(self.video_stream, &mut stats) }
                .ok()
                .map(|_| stats.dwByteCountQueued)
        };
        let mut since = Instant::now();
        let mut least = u32::MAX;
        while let Some(bytes) = queued() {
            if bytes <= SAVE_QUEUE_BYTES {
                return true;
            }
            if bytes < least {
                least = bytes;
                since = Instant::now();
            }
            if since.elapsed() > Duration::from_millis(500) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        false
    }

    fn finish(self) -> Result<()> {
        unsafe { self.writer.Finalize().context("SinkWriter Finalize") }
    }
}

fn mux_mp4(
    tmp_path: &Path,
    meta: &StreamMeta,
    packets: &[EncodedPacket],
    audio_pcm: Option<&[i16]>,
    clip_start: f64,
) -> Result<()> {
    let pcm = audio_pcm.unwrap_or_default();
    let mut writer = Mp4Writer::open(tmp_path, meta, clip_start, !pcm.is_empty())?;
    let mut audio = pcm.chunks(4800 * CHANNELS).peekable();
    let mut pace = true;
    for pkt in packets {
        while audio.peek().is_some()
            && Mp4Writer::audio_time(writer.audio_frames) < writer.video_time(pkt)
        {
            writer.write_audio(audio.next().unwrap())?;
        }
        writer.write_video(pkt)?;
        pace = pace && (!pkt.data.on_drive() || writer.wait_for_queue());
    }
    for chunk in audio {
        writer.write_audio(chunk)?;
    }
    writer.finish()
}

// ============================================================================
// Video Thumbnail Extraction via MFCreateSourceReaderFromURL
// ============================================================================

#[derive(Debug, Clone)]
pub struct VideoThumbnail {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

/// Decode a single representative frame from an `.mp4` / `.mkv` / `.mov` / `.webm` file
/// and downscale to at most `max_width` pixels wide (RGBA8).
pub fn extract_video_thumbnail(path: &Path, max_width: usize) -> Option<VideoThumbnail> {
    if !path.is_file() {
        return None;
    }
    extract_video_thumbnail_mf(path, max_width)
        .or_else(|| extract_video_thumbnail_ffmpeg(path, max_width))
}

fn extract_video_thumbnail_ffmpeg(path: &Path, max_width: usize) -> Option<VideoThumbnail> {
    let ffmpeg = super::edit::ffmpeg_path()?;
    let scale = if max_width > 0 {
        format!("scale='min(iw,{max_width})':-2:flags=area+accurate_rnd")
    } else {
        "scale=iw:ih".to_string()
    };
    let mut cmd = Command::new(ffmpeg);
    cmd.creation_flags(0x08000000)
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-protocol_whitelist",
            "file,pipe",
            "-ss",
            "00:00:01",
            "-i",
        ])
        .arg(path)
        .args([
            "-frames:v",
            "1",
            "-vf",
            &scale,
            "-f",
            "image2pipe",
            "-vcodec",
            "png",
            "pipe:1",
        ]);
    // A damaged file must not leave the Library waiting forever.
    let out = super::winutil::run_child_within(&mut cmd, Duration::from_secs(20))
        .map_err(|e| log::warn!("Preview picture failed: {e}"))
        .ok()?;
    if !out.status.success() || out.stdout.is_empty() {
        return None;
    }
    let img = image::load_from_memory_with_format(&out.stdout, image::ImageFormat::Png)
        .ok()?
        .to_rgba8();
    let (w, h) = img.dimensions();
    Some(VideoThumbnail {
        width: w as usize,
        height: h as usize,
        rgba: img.into_raw(),
    })
}

fn extract_video_thumbnail_mf(path: &Path, max_width: usize) -> Option<VideoThumbnail> {
    let _com = com_init_mta();
    ensure_mf_started();

    let mut attrs_opt: Option<IMFAttributes> = None;
    unsafe { MFCreateAttributes(&mut attrs_opt, 1).ok()? };
    let attrs = attrs_opt?;
    unsafe {
        attrs
            .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
            .ok()?;
    }

    let url = HSTRING::from(path.as_os_str());
    let reader: IMFSourceReader =
        unsafe { MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), &attrs).ok()? };

    let rgb_type: IMFMediaType = unsafe { MFCreateMediaType().ok()? };
    unsafe {
        rgb_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .ok()?;
        rgb_type
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
            .ok()?;
        reader
            .SetCurrentMediaType(
                MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                None,
                &rgb_type,
            )
            .ok()?;
    }

    // Seek to ~25% into the clip so thumbnails don't land on a black intro frame
    if let Ok(dur_pv) = unsafe {
        reader.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
    } {
        if let Ok(dur_i64) = i64::try_from(&dur_pv) {
            if dur_i64 > 10_000_000 {
                let target = dur_i64 / 4;
                let seek_pv = PROPVARIANT::from(target);
                unsafe {
                    let _ = reader.SetCurrentPosition(&GUID::zeroed(), &seek_pv);
                }
            }
        }
    }

    // Read until we get a non-null video sample (up to a few reads for stream-tick/preroll
    // or MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED on the first decoded H.264/HEVC frame).
    let mut sample_opt: Option<IMFSample> = None;
    for _ in 0..8 {
        let mut flags = 0u32;
        let mut sample = None;
        let ok = unsafe {
            reader.ReadSample(
                MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                0,
                None,
                Some(&mut flags),
                None,
                Some(&mut sample),
            )
        };
        if ok.is_err() {
            break;
        }
        if sample.is_some() {
            sample_opt = sample;
            break;
        }
        // MF_SOURCE_READERF_ENDOFSTREAM = 0x2
        if (flags & 0x2) != 0 {
            break;
        }
    }

    let sample = sample_opt?;

    // Query the current media type AFTER ReadSample so we see any stride or coded-size
    // change announced on the first decoded frame (e.g. 1080px-wide H.264 padded to 1088).
    let cur_type = unsafe {
        reader
            .GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)
            .ok()?
    };
    let (src_w, src_h) = unpack_u64(unsafe { cur_type.GetUINT64(&MF_MT_FRAME_SIZE).ok()? });
    if src_w == 0 || src_h == 0 {
        return None;
    }
    let sw = src_w as usize;
    let sh = src_h as usize;

    let mf_stride = unsafe { cur_type.GetUINT32(&MF_MT_DEFAULT_STRIDE).ok() }.map(|u| u as i32);

    let buf: IMFMediaBuffer = unsafe { sample.ConvertToContiguousBuffer().ok()? };

    // Prefer IMF2DBuffer::Lock2D when available because it reports the buffer's exact
    // row pitch and top-row pointer directly (handling padded widths and negative strides).
    let (raw, row_stride, flip_y) = if let Ok(b2d) =
        buf.cast::<windows::Win32::Media::MediaFoundation::IMF2DBuffer>()
    {
        let mut scanline0: *mut u8 = std::ptr::null_mut();
        let mut pitch: i32 = 0;
        let locked = unsafe { b2d.Lock2D(&mut scanline0, &mut pitch).is_ok() };
        if locked && !scanline0.is_null() && (pitch.unsigned_abs() as usize) >= sw * 4 {
            let row_bytes = sw * 4;
            let mut packed = vec![0u8; row_bytes * sh];
            for y in 0..sh {
                // SAFETY: `Lock2D` guarantees `scanline0` points to row 0 and each subsequent row
                // is spaced by `pitch` bytes (positive top-down or negative bottom-up) for `sh` rows.
                unsafe {
                    let src_row = scanline0.offset((y as isize) * (pitch as isize));
                    std::ptr::copy_nonoverlapping(
                        src_row,
                        packed.as_mut_ptr().add(y * row_bytes),
                        row_bytes,
                    );
                }
            }
            unsafe {
                let _ = b2d.Unlock2D();
            }
            (packed, row_bytes, false)
        } else {
            if locked {
                unsafe {
                    let _ = b2d.Unlock2D();
                }
            }
            let bytes = unsafe {
                let mut ptr = std::ptr::null_mut();
                let mut cur_len = 0u32;
                buf.Lock(&mut ptr, None, Some(&mut cur_len)).ok()?;
                let v = std::slice::from_raw_parts(ptr, cur_len as usize).to_vec();
                buf.Unlock().ok()?;
                v
            };
            let stride = mf_stride
                .map(|s| s.unsigned_abs() as usize)
                .filter(|&s| s >= sw * 4)
                .or_else(|| {
                    (bytes.len() >= sw * 4 * sh && bytes.len() % sh == 0)
                        .then_some(bytes.len() / sh)
                })
                .unwrap_or(sw * 4);
            (bytes, stride, mf_stride.is_some_and(|s| s < 0))
        }
    } else {
        let bytes = unsafe {
            let mut ptr = std::ptr::null_mut();
            let mut cur_len = 0u32;
            buf.Lock(&mut ptr, None, Some(&mut cur_len)).ok()?;
            let v = std::slice::from_raw_parts(ptr, cur_len as usize).to_vec();
            buf.Unlock().ok()?;
            v
        };
        let stride = mf_stride
            .map(|s| s.unsigned_abs() as usize)
            .filter(|&s| s >= sw * 4)
            .or_else(|| {
                (bytes.len() >= sw * 4 * sh && bytes.len() % sh == 0).then_some(bytes.len() / sh)
            })
            .unwrap_or(sw * 4);
        (bytes, stride, mf_stride.is_some_and(|s| s < 0))
    };

    if raw.len() < row_stride * sh {
        return None;
    }

    // HEVC/H.264 can store 1080x1440 visible pixels in a 1088x1440 padded surface.
    // MFVideoArea contains two 4-byte offsets followed by the visible width and height.
    use windows::Win32::Media::MediaFoundation::{
        MF_MT_GEOMETRIC_APERTURE, MF_MT_MINIMUM_DISPLAY_APERTURE,
    };
    let native =
        unsafe { reader.GetNativeMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0) }.ok();
    let aperture_on = |mt: &IMFMediaType, key: &GUID| -> Option<(usize, usize)> {
        let mut area = [0u8; 16];
        unsafe { mt.GetBlob(key, &mut area, None) }.ok()?;
        if area[..8] != [0; 8] {
            return None;
        }
        let w = u32::from_le_bytes(area[8..12].try_into().ok()?) as usize;
        let h = u32::from_le_bytes(area[12..].try_into().ok()?) as usize;
        (w > 0 && h > 0 && w <= sw && h <= sh).then_some((w, h))
    };
    let (visible_w, visible_h) = aperture_on(&cur_type, &MF_MT_MINIMUM_DISPLAY_APERTURE)
        .or_else(|| aperture_on(&cur_type, &MF_MT_GEOMETRIC_APERTURE))
        .or_else(|| {
            native
                .as_ref()
                .and_then(|n| aperture_on(n, &MF_MT_MINIMUM_DISPLAY_APERTURE))
        })
        .or_else(|| {
            native
                .as_ref()
                .and_then(|n| aperture_on(n, &MF_MT_GEOMETRIC_APERTURE))
        })
        .unwrap_or((sw, sh));
    let (dst_w, dst_h) = thumbnail_dims(visible_w, visible_h, max_width);
    let rgba = resample_bgrx_to_rgba(
        &raw, row_stride, sh, flip_y, visible_w, visible_h, dst_w, dst_h,
    );

    Some(VideoThumbnail {
        width: dst_w,
        height: dst_h,
        rgba,
    })
}

/// Output size for a `src_w`x`src_h` frame limited to `max_width` (never upscales).
fn thumbnail_dims(src_w: usize, src_h: usize, max_width: usize) -> (usize, usize) {
    if max_width > 0 && src_w > max_width {
        let h = ((src_h as f64) * (max_width as f64) / (src_w as f64))
            .round()
            .max(1.0) as usize;
        (max_width, h)
    } else {
        (src_w, src_h)
    }
}

/// Source taps and normalized weights for area-averaging `src` samples down to `dst`.
fn area_taps(src: usize, dst: usize) -> Vec<Vec<(usize, f32)>> {
    let scale = src as f64 / dst as f64;
    (0..dst)
        .map(|d| {
            let (x0, x1) = (d as f64 * scale, (d + 1) as f64 * scale);
            let last = (x1.ceil() as usize).min(src);
            (x0.floor() as usize..last)
                .filter_map(|s| {
                    let w = (x1.min(s as f64 + 1.0) - x0.max(s as f64)) / scale;
                    (w > 1e-6).then_some((s, w as f32))
                })
                .collect()
        })
        .collect()
}

/// Area-average (box filter) downscale of a BGRX frame to RGBA. Every source pixel
/// contributes, so fine detail and text stay smooth instead of aliasing like the old
/// nearest-neighbour sampling. `rows` is the stored row count (for bottom-up frames).
#[allow(clippy::too_many_arguments)]
fn resample_bgrx_to_rgba(
    raw: &[u8],
    row_stride: usize,
    rows: usize,
    flip_y: bool,
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
) -> Vec<u8> {
    let src_row = |y: usize| {
        let row = if flip_y { rows - 1 - y } else { y };
        &raw[row * row_stride..]
    };
    if dst_w == src_w && dst_h == src_h {
        let mut rgba = Vec::with_capacity(dst_w * dst_h * 4);
        for y in 0..src_h {
            for &[b, g, r, _] in src_row(y)[..src_w * 4].as_chunks::<4>().0 {
                rgba.extend_from_slice(&[r, g, b, 255]);
            }
        }
        return rgba;
    }
    let xt = area_taps(src_w, dst_w);
    let yt = area_taps(src_h, dst_h);
    let mut rgba = vec![0u8; dst_w * dst_h * 4];
    let mut line = vec![0f32; dst_w * 3];
    let mut acc = vec![0f32; dst_w * 3];
    for (dy, ytaps) in yt.iter().enumerate() {
        acc.fill(0.0);
        for &(sy, wy) in ytaps {
            let src = src_row(sy);
            for (dx, taps) in xt.iter().enumerate() {
                let (mut b, mut g, mut r) = (0f32, 0f32, 0f32);
                for &(sx, wx) in taps {
                    let p = &src[sx * 4..sx * 4 + 3];
                    b += p[0] as f32 * wx;
                    g += p[1] as f32 * wx;
                    r += p[2] as f32 * wx;
                }
                line[dx * 3..dx * 3 + 3].copy_from_slice(&[r, g, b]);
            }
            for (a, l) in acc.iter_mut().zip(&line) {
                *a += l * wy;
            }
        }
        let out = &mut rgba[dy * dst_w * 4..(dy + 1) * dst_w * 4];
        for (px, c) in out
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(acc.as_chunks::<3>().0)
        {
            for (o, v) in px.iter_mut().zip(c) {
                *o = (v + 0.5).clamp(0.0, 255.0) as u8;
            }
            px[3] = 255;
        }
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Clips must have the same colors whichever converter a PC ends up using.
    #[test]
    #[ignore = "requires a Windows display and D3D11"]
    fn cpu_colors_match_the_graphics_card() {
        let c = DxgiCapturer::new(1).unwrap();
        let mut conv = BgraToNv12::new(&c, c.width, c.height).unwrap();
        assert!(conv.uses_gpu_nv12());
        let (w, h) = (c.width as usize, c.height as usize);
        let center = |v: &[u8]| {
            let uv = w * h + w * (h / 4) + w / 2;
            [v[w * (h / 2) + w / 2], v[uv], v[uv + 1]]
        };
        let mut worst = 0;
        for color in [
            0xffff0000u32,
            0xff00ff00,
            0xff0000ff,
            0xffffffff,
            0xff000000,
            0xff808080,
            0xffc85028,
        ] {
            let pixels = vec![color; w * h];
            unsafe {
                c.context.UpdateSubresource(
                    &c.latest_bgra,
                    0,
                    None,
                    pixels.as_ptr().cast(),
                    c.width * 4,
                    0,
                )
            };
            let Nv12Frame::CpuBuffer(gpu) = conv.convert_desktop(&c, false).unwrap() else {
                panic!("expected pixels")
            };
            let bytes: Vec<u8> = pixels.iter().flat_map(|p| p.to_le_bytes()).collect();
            let (gpu, cpu) = (
                center(&gpu),
                center(&bgra_to_nv12_cpu(&bytes, w * 4, w, h, w, h)),
            );
            println!("{color:08x}: graphics card {gpu:?}, processor {cpu:?}");
            worst = gpu
                .iter()
                .zip(cpu)
                .map(|(a, b)| a.abs_diff(b))
                .chain([worst])
                .max()
                .unwrap();
        }
        assert!(worst <= 2, "colors differ by {worst}");
    }
    use tempfile::tempdir;

    #[test]
    #[ignore = "requires animated fullscreen Minecraft Java on primary monitor"]
    fn live_fullscreen_present_rate() {
        let hwnd = unsafe { GetForegroundWindow() };
        assert!(winutil::foreground_window().is_some_and(|w| w.minecraft_java));
        let mut original = RECT::default();
        unsafe {
            GetWindowRect(hwnd, &mut original).unwrap();
        }
        let mut settings = Settings::default();
        settings.clip_mode = "video".into();
        settings.video_format = "av1".into();
        settings.video_fps = 30;
        let video = VideoRecorder::new(Instant::now(), &settings);
        video.sync(true, &settings);
        let mut previous = 0;
        let mut rates = Vec::new();
        for _ in 0..15 {
            std::thread::sleep(Duration::from_secs(1));
            if unsafe { GetForegroundWindow() } != hwnd {
                break;
            }
            let current = video.status().fresh_frames;
            rates.push(current - previous);
            previous = current;
        }
        video.stop();
        println!(
            "fresh frames/s={rates:?}, reconnects={}",
            video.status().reconnections
        );
        assert_eq!(rates.len(), 15, "game lost focus during measurement");
        std::thread::sleep(Duration::from_millis(250));
        let mut restored = RECT::default();
        unsafe {
            GetWindowRect(hwnd, &mut restored).unwrap();
        }
        assert_eq!(restored, original);
        assert!(rates[2..].iter().all(|n| *n >= 25));
    }

    #[test]
    #[ignore = "interactive near-fullscreen transitions; requires Python glfw"]
    fn live_windowed_transitions() -> Result<()> {
        let _com = com_init_mta();
        let mut capture = DxgiCapturer::new(1)?;
        let mut pattern = Command::new("python")
            .arg("tools/fullscreen_qa.py")
            .spawn()?;
        let stop = AtomicBool::new(false);
        let mut losses = 0;
        let mut frames = [0; 16];
        let start = Instant::now();
        while pattern.try_wait()?.is_none() {
            match capture.poll_frame(16) {
                Ok(true) => frames[start.elapsed().as_secs().min(15) as usize] += 1,
                Ok(false) => (),
                Err(CaptureErr::AccessLost) => {
                    losses += 1;
                    capture.reconnect(&stop, false, 0).map_err(|e| match e {
                        ReconnectErr::AccessDenied(err) => err.into(),
                        ReconnectErr::Other(err) => err,
                    })?;
                }
                Err(CaptureErr::ProtectedDenied(e)) => return Err(e.into()),
                Err(CaptureErr::Fatal(e)) => return Err(e),
            }
        }
        println!("losses={losses} frames/s={frames:?}");
        assert!(pattern.wait()?.success());
        assert!(frames[2..7].iter().chain(&frames[9..14]).all(|n| *n > 10));
        Ok(())
    }

    /// Fill the captured image with a synthetic picture, without reading any desktop pixels.
    fn paint_desktop(capture: &mut DxgiCapturer, pixels: &[u32]) {
        unsafe {
            capture.context.UpdateSubresource(
                &capture.latest_bgra,
                0,
                None,
                pixels.as_ptr().cast(),
                capture.width * 4,
                0,
            );
        }
        capture.desktop_revision += 1;
    }

    fn read_desktop(capture: &DxgiCapturer) -> Result<Vec<u32>> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        let mut staging = None;
        unsafe {
            capture.latest_bgra.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            capture
                .device
                .CreateTexture2D(&desc, None, Some(&mut staging))?;
            let staging = staging.unwrap();
            capture.context.CopyResource(&staging, &capture.latest_bgra);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            capture
                .context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let mut out = Vec::new();
            for y in 0..capture.height as usize {
                let row = mapped
                    .pData
                    .cast::<u8>()
                    .add(y * mapped.RowPitch as usize)
                    .cast::<u32>();
                out.extend(
                    std::slice::from_raw_parts(row, capture.width as usize)
                        .iter()
                        .map(|p| p & 0xff_ffff),
                );
            }
            capture.context.Unmap(&staging, 0);
            Ok(out)
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and D3D11 video processor"]
    fn still_cursor_reuses_frames_and_never_leaves_trails() -> Result<()> {
        use windows::Win32::UI::WindowsAndMessaging::{LoadCursorW, IDC_ARROW, IDC_IBEAM};
        let mut capture = DxgiCapturer::new(1)?;
        let mut converter = BgraToNv12::new(&capture, capture.width & !1, capture.height & !1)?;
        assert!(converter.uses_gpu_nv12());
        let gray = vec![0x808080u32; (capture.width * capture.height) as usize];
        paint_desktop(&mut capture, &gray);
        let converted = |c: &BgraToNv12| c.gpu.as_ref().unwrap().pool_idx;
        let (left, top) = (capture.mon_left, capture.mon_top);
        let arrow = unsafe { LoadCursorW(None, IDC_ARROW)? };
        let beam = unsafe { LoadCursorW(None, IDC_IBEAM)? };
        let mut count = 0;
        // Each distinct picture converts once, however long it stays on screen.
        for pointer in [
            None,
            Some((arrow, left + 100, top + 100)),
            Some((arrow, left + 101, top + 100)),
            Some((beam, left + 101, top + 100)),
            None,
        ] {
            for _ in 0..120 {
                converter.convert(&capture, pointer, true)?;
            }
            count += 1;
            assert_eq!(converted(&converter), count, "{pointer:?}");
        }
        // The regular shape recheck must not force another conversion.
        converter.convert(&capture, Some((arrow, left + 9, top + 9)), true)?;
        std::thread::sleep(Duration::from_millis(1100));
        converter.convert(&capture, Some((arrow, left + 9, top + 9)), true)?;
        assert_eq!(converted(&converter), count + 1);
        // A new desktop image always converts, and an off-screen pointer changes nothing.
        paint_desktop(&mut capture, &gray);
        for pointer in [None, Some((arrow, left - 1000, top))] {
            converter.convert(&capture, pointer, true)?;
            assert_eq!(converted(&converter), count + 2);
        }
        assert!(converter.gpu.as_ref().unwrap().nv12_staging.is_none());
        assert!(read_desktop(&capture)? == gray, "cursor left a trail");
        assert!(DxgiCapturer::cursor_state(false).is_none());
        Ok(())
    }

    /// The GPU overlay must look exactly like Windows' own cursor drawing.
    #[test]
    #[ignore = "requires an interactive Windows desktop and D3D11"]
    fn gpu_cursor_matches_windows_drawing() -> Result<()> {
        use windows::Win32::Graphics::Gdi::*;
        use windows::Win32::UI::WindowsAndMessaging::{
            DrawIconEx, GetIconInfo, LoadCursorW, DI_NORMAL, ICONINFO, IDC_ARROW, IDC_CROSS,
            IDC_HAND, IDC_IBEAM, IDC_SIZEALL, IDC_WAIT,
        };
        let mut capture = DxgiCapturer::new(1)?;
        let (w, h) = (capture.width as i32, capture.height as i32);
        // A colorful backdrop, so blending and inversion are both exercised.
        let backdrop: Vec<u32> = (0..h)
            .flat_map(|y| {
                (0..w).map(move |x| {
                    ((x * 7 & 255) << 16 | (y * 5 & 255) << 8 | ((x + y) * 3 & 255)) as u32
                })
            })
            .collect();
        paint_desktop(&mut capture, &backdrop);
        let mut overlay = cursor::Overlay::default();
        for id in [
            IDC_ARROW,
            IDC_CROSS,
            IDC_HAND,
            IDC_IBEAM,
            IDC_SIZEALL,
            IDC_WAIT,
        ] {
            let handle = unsafe { LoadCursorW(None, id)? };
            let mut info = ICONINFO::default();
            unsafe {
                GetIconInfo(handle.into(), &mut info)?;
                let _ = DeleteObject(info.hbmMask.into());
                let _ = DeleteObject(info.hbmColor.into());
            }
            for (x, y) in [(300, 200), (0, 0), (w - 1, h - 1), (w - 3, 2), (3, h - 4)] {
                let expected = unsafe {
                    let bmi = BITMAPINFO {
                        bmiHeader: BITMAPINFOHEADER {
                            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                            biWidth: w,
                            biHeight: -h,
                            biPlanes: 1,
                            biBitCount: 32,
                            ..Default::default()
                        },
                        ..Default::default()
                    };
                    let mut bits = std::ptr::null_mut();
                    let dib = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
                    let dc = CreateCompatibleDC(None);
                    let old = SelectObject(dc, dib.into());
                    let len = backdrop.len();
                    std::slice::from_raw_parts_mut(bits.cast::<u32>(), len)
                        .copy_from_slice(&backdrop);
                    DrawIconEx(
                        dc,
                        x - info.xHotspot as i32,
                        y - info.yHotspot as i32,
                        handle.into(),
                        0,
                        0,
                        0,
                        None,
                        DI_NORMAL,
                    )?;
                    let _ = GdiFlush();
                    let out: Vec<u32> = std::slice::from_raw_parts(bits.cast::<u32>(), len)
                        .iter()
                        .map(|p| p & 0xff_ffff)
                        .collect();
                    SelectObject(dc, old);
                    let _ = DeleteDC(dc);
                    let _ = DeleteObject(dib.into());
                    out
                };
                let at = overlay
                    .place(
                        &capture,
                        Some((handle, capture.mon_left + x, capture.mon_top + y)),
                    )
                    .context("cursor should be visible")?;
                assert!(overlay.draw(&capture, at));
                let drawn = read_desktop(&capture)?;
                overlay.restore(&capture, at);
                let off = drawn
                    .iter()
                    .zip(&expected)
                    .map(|(a, b)| {
                        a.to_le_bytes()
                            .iter()
                            .zip(b.to_le_bytes())
                            .map(|(a, b)| a.abs_diff(b))
                            .max()
                            .unwrap()
                    })
                    .max()
                    .unwrap();
                assert!(off <= 2, "{id:?} at {x},{y} differs by {off}");
                assert!(expected != backdrop);
                assert!(read_desktop(&capture)? == backdrop, "cursor left a trail");
            }
        }
        Ok(())
    }

    /// Destroying a busy hardware encoder used to crash the app.
    #[test]
    #[ignore = "stress test, requires a hardware encoder"]
    fn restarting_a_busy_encoder_is_safe() -> Result<()> {
        let _com = com_init_mta();
        ensure_mf_started();
        let secs = std::env::var("CLIP_IT_STRESS_SECS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(20);
        let started = Instant::now();
        let restarts = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope| {
            let workers: Vec<_> = (0..3)
                .map(|worker| {
                    let (started, restarts) = (&started, &restarts);
                    scope.spawn(move || -> Result<Duration> {
                        let _com = com_init_mta();
                        let mut device = None;
                        unsafe {
                            D3D11CreateDevice(
                                None,
                                windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE,
                                HMODULE::default(),
                                D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                                None,
                                D3D11_SDK_VERSION,
                                Some(&mut device),
                                None,
                                None,
                            )?;
                        }
                        let device = device.unwrap();
                        let stop = AtomicBool::new(false);
                        let (mut run, mut slowest) = (worker, Duration::ZERO);
                        while started.elapsed() < Duration::from_secs(secs) {
                            let codec = if run % 2 == 0 {
                                VideoCodec::Av1
                            } else {
                                VideoCodec::H264
                            };
                            let mut enc = MfVideoEncoder::new(
                                codec, &device, false, 1280, 720, 30, 4_000_000,
                            )?;
                            assert!(enc.is_hardware);
                            for i in 0..run % 5 {
                                // A busy PC can time out here, which is exactly when the app restarts the encoder.
                                let _ = enc.encode_frame(
                                    Nv12Frame::CpuBuffer(vec![90; 1280 * 720 * 3 / 2]),
                                    i as f64 / 30.,
                                    1. / 30.,
                                    &stop,
                                );
                            }
                            let at = Instant::now();
                            enc.shutdown();
                            slowest = slowest.max(at.elapsed());
                            run += 1;
                            eprintln!(
                                "{} restarts, slowest shutdown {slowest:?}",
                                restarts.fetch_add(1, Ordering::Relaxed) + 1
                            );
                        }
                        Ok(slowest)
                    })
                })
                .collect();
            for worker in workers {
                worker.join().unwrap()?;
            }
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires hardware AV1 encoding with D3D11 input"]
    fn static_gpu_frame_keeps_av1_timestamps() -> Result<()> {
        let _com = com_init_mta();
        ensure_mf_started();
        let mut capture = DxgiCapturer::new(1)?;
        let mut converter = BgraToNv12::new(&capture, 1920, 1080)?;
        let mut encoder = MfVideoEncoder::new(
            VideoCodec::Av1,
            &capture.device,
            true,
            1920,
            1080,
            30,
            4_400_000,
        )?;
        assert!(encoder.uses_d3d11_input && converter.uses_gpu_nv12());
        let stop = AtomicBool::new(false);
        let mut times = Vec::new();
        for tick in 0..90 {
            if tick == 0 || tick == 60 {
                let color = if tick == 0 { 0xff808080u32 } else { 0xff303030 };
                let pixels = vec![color; (capture.width * capture.height) as usize];
                unsafe {
                    capture.context.UpdateSubresource(
                        &capture.latest_bgra,
                        0,
                        None,
                        pixels.as_ptr().cast(),
                        capture.width * 4,
                        0,
                    );
                }
                capture.desktop_revision += 1;
            }
            let frame = converter.convert(&capture, None, true)?;
            let packets = encoder.encode_frame(frame, tick as f64 / 30.0, 1.0 / 30.0, &stop)?;
            times.extend(packets.into_iter().map(|packet| packet.0));
        }
        encoder.shutdown();
        assert_eq!(converter.gpu.as_ref().unwrap().pool_idx, 2);
        assert!(times.len() > 60);
        for (i, pts) in times.iter().enumerate() {
            assert!((pts - i as f64 / 30.0).abs() < 0.00001);
        }
        Ok(())
    }

    #[test]
    fn test_compute_output_size() {
        assert_eq!(compute_output_size(2560, 1440, "1080p"), (1920, 1080));
        assert_eq!(compute_output_size(2560, 1440, "720p"), (1280, 720));
        assert_eq!(compute_output_size(1920, 1080, "1080p"), (1920, 1080));
        assert_eq!(compute_output_size(1366, 768, "1080p"), (1366, 768));
        assert_eq!(compute_output_size(1365, 767, "native"), (1364, 766));

        // New downscale presets on 4K (16:9) and 5K (16:9).
        assert_eq!(compute_output_size(3840, 2160, "360p"), (640, 360));
        assert_eq!(compute_output_size(3840, 2160, "480p"), (852, 480));
        assert_eq!(compute_output_size(3840, 2160, "720p"), (1280, 720));
        assert_eq!(compute_output_size(3840, 2160, "1080p"), (1920, 1080));
        assert_eq!(compute_output_size(3840, 2160, "1440p"), (2560, 1440));
        assert_eq!(compute_output_size(3840, 2160, "2160p"), (3840, 2160));
        assert_eq!(compute_output_size(3840, 2160, "native"), (3840, 2160));
        assert_eq!(compute_output_size(5120, 2880, "2160p"), (3840, 2160));

        // Never upscale when source height is smaller than or equal to the preset.
        assert_eq!(compute_output_size(1920, 1080, "1440p"), (1920, 1080));
        assert_eq!(compute_output_size(1920, 1080, "2160p"), (1920, 1080));
        assert_eq!(compute_output_size(2560, 1440, "1440p"), (2560, 1440));
        assert_eq!(compute_output_size(2560, 1440, "2160p"), (2560, 1440));
        assert_eq!(compute_output_size(640, 360, "480p"), (640, 360));
        assert_eq!(compute_output_size(1365, 767, "1440p"), (1364, 766));

        // Non-16:9 aspect ratios (ultrawide 21:9, 16:10, portrait).
        assert_eq!(compute_output_size(3440, 1440, "360p"), (860, 360));
        assert_eq!(compute_output_size(3440, 1440, "480p"), (1146, 480));
        assert_eq!(compute_output_size(3440, 1440, "1440p"), (3440, 1440));
        assert_eq!(compute_output_size(3440, 1440, "2160p"), (3440, 1440));
        assert_eq!(compute_output_size(2560, 1600, "1440p"), (2304, 1440));
        assert_eq!(compute_output_size(2560, 1600, "2160p"), (2560, 1600));
        assert_eq!(compute_output_size(1080, 1920, "1440p"), (810, 1440));
        assert_eq!(compute_output_size(1080, 1920, "2160p"), (1080, 1920));

        // Invariants across all exposed presets and display shapes.
        for (src_w, src_h) in [
            (640, 360),
            (1365, 767),
            (1920, 1080),
            (2560, 1440),
            (3440, 1440),
            (3840, 2160),
            (5120, 2880),
            (1080, 1920),
        ] {
            for &preset in &config::VIDEO_RESOLUTIONS {
                let (w, h) = compute_output_size(src_w, src_h, preset);
                assert_eq!(w % 2, 0, "{src_w}x{src_h} @ {preset} width {w} not even");
                assert_eq!(h % 2, 0, "{src_w}x{src_h} @ {preset} height {h} not even");
                assert!(
                    w <= src_w && h <= src_h,
                    "{src_w}x{src_h} @ {preset} upscaled to {w}x{h}"
                );
                let ideal_w = (src_w as f64) * (h as f64) / (src_h as f64);
                assert!(
                    (w as f64 - ideal_w).abs() <= 2.0,
                    "{src_w}x{src_h} @ {preset} -> {w}x{h} drifted from ideal width {ideal_w:.2}"
                );
            }
        }

        // VideoCaptureConfig treats resolution preset changes as a capture shape change.
        let mut a = Settings::default();
        let mut b = Settings::default();
        b.video_resolution = "1440p".into();
        let cfg_a = VideoCaptureConfig::from_settings(&a);
        let cfg_b = VideoCaptureConfig::from_settings(&b);
        assert!(cfg_a.capture_shape_differs(&cfg_b));
        a.video_resolution = "1440p".into();
        assert!(!VideoCaptureConfig::from_settings(&a).capture_shape_differs(&cfg_b));
    }

    #[test]
    fn thumbnail_dims_downscales_keeping_aspect_and_never_upscales() {
        assert_eq!(thumbnail_dims(1920, 1080, 960), (960, 540));
        assert_eq!(thumbnail_dims(2560, 1440, 1440), (1440, 810));
        assert_eq!(thumbnail_dims(1280, 720, 1920), (1280, 720));
        assert_eq!(thumbnail_dims(1280, 720, 0), (1280, 720));
    }

    #[test]
    fn area_taps_weights_cover_each_output_pixel() {
        for (src, dst) in [(1920, 960), (1920, 1440), (1280, 480), (7, 3), (5, 5)] {
            let taps = area_taps(src, dst);
            assert_eq!(taps.len(), dst);
            for t in &taps {
                let sum: f32 = t.iter().map(|&(_, w)| w).sum();
                assert!(
                    (sum - 1.0).abs() < 1e-4,
                    "{src}->{dst} weights sum to {sum}"
                );
                assert!(t.iter().all(|&(s, _)| s < src));
            }
        }
    }

    fn bgrx_frame(
        w: usize,
        h: usize,
        stride: usize,
        px: impl Fn(usize, usize) -> [u8; 3],
    ) -> Vec<u8> {
        let mut raw = vec![0u8; stride * h];
        for y in 0..h {
            for x in 0..w {
                let [r, g, b] = px(x, y);
                raw[y * stride + x * 4..y * stride + x * 4 + 4].copy_from_slice(&[b, g, r, 0]);
            }
        }
        raw
    }

    #[test]
    fn resample_averages_fine_detail_instead_of_dropping_pixels() {
        // 1-px black/white stripes: nearest-neighbour picked only one colour (harsh
        // aliasing); area averaging must blend every source pixel into mid-grey.
        let (w, h) = (8, 4);
        let raw = bgrx_frame(
            w,
            h,
            w * 4,
            |x, _| if x % 2 == 0 { [255; 3] } else { [0; 3] },
        );
        let out = resample_bgrx_to_rgba(&raw, w * 4, h, false, w, h, 4, 2);
        assert_eq!(out.len(), 4 * 2 * 4);
        for px in out.chunks_exact(4) {
            assert!((126..=129).contains(&px[0]), "expected grey, got {px:?}");
            assert_eq!(px[0], px[1]);
            assert_eq!(px[1], px[2]);
            assert_eq!(px[3], 255);
        }
    }

    #[test]
    fn resample_swizzles_bgr_flips_and_respects_stride() {
        let (w, h, stride) = (2, 2, 16);
        let raw = bgrx_frame(w, h, stride, |x, y| [10 + x as u8, 20 + y as u8, 30]);
        // Same size: exact copy with BGR -> RGB and padding rows skipped.
        let out = resample_bgrx_to_rgba(&raw, stride, h, false, w, h, w, h);
        assert_eq!(
            out,
            vec![10, 20, 30, 255, 11, 20, 30, 255, 10, 21, 30, 255, 11, 21, 30, 255]
        );
        // Bottom-up frames come out upright.
        let flipped = resample_bgrx_to_rgba(&raw, stride, h, true, w, h, w, h);
        assert_eq!(&flipped[..4], &[10, 21, 30, 255]);
        assert_eq!(&flipped[8..12], &[10, 20, 30, 255]);
    }

    #[test]
    fn resample_ignores_padded_columns_beyond_visible_width() {
        // 6 visible columns stored in an 8-wide surface whose padding is green.
        let (w, h, padded) = (6, 2, 8);
        let raw = bgrx_frame(padded, h, padded * 4, |x, _| {
            if x < w {
                [200, 0, 0]
            } else {
                [0, 255, 0]
            }
        });
        for (dw, dh) in [(w, h), (3, 1)] {
            let out = resample_bgrx_to_rgba(&raw, padded * 4, h, false, w, h, dw, dh);
            assert_eq!(out.len(), dw * dh * 4);
            assert!(
                out.chunks_exact(4).all(|p| p == [200, 0, 0, 255]),
                "{dw}x{dh}: {out:?}"
            );
        }
    }

    #[test]
    fn resample_non_integer_ratio_keeps_smooth_gradient() {
        let (w, h) = (1920, 4);
        let raw = bgrx_frame(w, h, w * 4, |x, _| [(x * 255 / (w - 1)) as u8, 0, 0]);
        let out = resample_bgrx_to_rgba(&raw, w * 4, h, false, w, h, 1440, 3);
        let reds: Vec<u8> = out.chunks_exact(4).take(1440).map(|p| p[0]).collect();
        assert!(reds.windows(2).all(|p| p[1] >= p[0] && p[1] - p[0] <= 1));
        assert!(reds[0] <= 1 && reds[1439] >= 254);
    }

    #[test]
    fn test_parse_annex_b_nals() {
        let sample = [
            0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1E, // SPS (type 7)
            0, 0, 0, 1, 0x68, 0xCE, 0x38, 0x80, // PPS (type 8)
            0, 0, 0, 1, 0x65, 0x88, 0x84, // IDR (type 5)
        ];
        let (idr, sp) = parse_annex_b_nals(&sample);
        assert!(idr);
        assert_eq!(
            sp.unwrap(),
            vec![0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1E, 0, 0, 0, 1, 0x68, 0xCE, 0x38, 0x80]
        );

        let pframe = [0, 0, 1, 0x41, 0x9A, 0x22];
        let (idr2, sp2) = parse_annex_b_nals(&pframe);
        assert!(!idr2);
        assert!(sp2.is_none());
    }

    #[test]
    fn test_parse_hevc_and_av1_and_bitrate_scaling() {
        // HEVC NAL types: VPS=32 (0x40), SPS=33 (0x42), PPS=34 (0x44), IDR_W_RADL=19 (0x26)
        let hevc = [
            0, 0, 0, 1, 0x40, 0x01, 0xAA, 0, 0, 0, 1, 0x42, 0x01, 0xBB, 0, 0, 0, 1, 0x44, 0x01,
            0xCC, 0, 0, 0, 1, 0x26, 0x01, 0xDD,
        ];
        let (kf, hdr) = parse_hevc_annex_b_nals(&hevc);
        assert!(kf);
        assert_eq!(
            hdr.unwrap(),
            vec![
                0, 0, 0, 1, 0x40, 0x01, 0xAA, 0, 0, 0, 1, 0x42, 0x01, 0xBB, 0, 0, 0, 1, 0x44, 0x01,
                0xCC
            ]
        );

        // AV1 temporal delimiter OBU (type 2, has_size=1, size=0) + sequence header OBU (type 1, has_size=1, size=2)
        let av1_kf = [0x12, 0x00, 0x0A, 0x02, 0x00, 0x00];
        assert!(parse_av1_obu_keyframe(&av1_kf));
        // Frame OBU only (type 6, has_size=1, size=2)
        let av1_inter = [0x32, 0x02, 0x10, 0x20];
        assert!(!parse_av1_obu_keyframe(&av1_inter));

        assert_eq!(VideoCodec::H264.effective_bitrate_bps(8), 8_000_000);
        assert_eq!(VideoCodec::Hevc.effective_bitrate_bps(8), 5_200_000);
        assert_eq!(VideoCodec::Av1.effective_bitrate_bps(8), 4_400_000);
        assert!(VideoCodec::Av1.effective_bitrate_bps(2) >= 1_000_000);
    }

    #[test]
    fn recording_check_accepts_held_pictures_and_detects_stale_or_undecodable_video() {
        let video = VideoRecorder::new(Instant::now(), &Settings::default());
        video.seed_test_packets(1, 1);
        let mut ring = video.ring.lock();
        assert!(!ring.needs_recovery(11.9));
        assert!(ring.needs_recovery(12.0));
        ring.packets.back_mut().unwrap().duration_secs = 12.0;
        assert!(!ring.needs_recovery(13.0));
        ring.keyframe_seqs.clear();
        assert!(ring.needs_recovery(13.0));
    }

    #[test]
    #[ignore = "requires live Windows screen capture"]
    fn live_recording_check_recovers_stalled_output() {
        let settings = Settings {
            video_fps: 30,
            video_resolution: "720p".into(),
            skip_unchanged_frames: true,
            ..Settings::default()
        };
        let video = VideoRecorder::new(Instant::now(), &settings);
        video.sync(true, &settings);
        let wait = |condition: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(12);
            while !condition() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
            condition()
        };
        assert!(wait(&|| video.buffered_seconds(None) > 0.5));
        let restarts = video.status().restarts;
        video.status.lock().simulate_no_output = true;
        std::thread::sleep(Duration::from_secs(11));
        assert_eq!(video.check_output(false), (false, true, restarts));
        video.set_retain_since(Some(0.0));
        video.check_output(true);
        std::thread::sleep(Duration::from_secs(3));
        assert_eq!(video.status().restarts, restarts);
        video.set_retain_since(None);
        video.check_output(true);
        assert!(wait(&|| video.status().restarts > restarts));
        video.status.lock().simulate_no_output = false;
        assert!(wait(&|| video
            .latest_buffered_ts()
            .is_some_and(|t| video.now_secs() - t < 0.5)));
        assert_eq!(video.check_output(true), (false, false, restarts + 1));
        video.stop();
    }

    #[test]
    fn held_frame_snapshot_trims_only_the_saved_tail() {
        let mut rb = VideoRingBuffer::default();
        let gen = rb.start_stream(VideoCodec::Av1, 640, 360, 30, 2_000_000, vec![], vec![]);
        rb.push(
            EncodedPacket {
                pts_secs: 1.0,
                duration_secs: 0.8,
                is_keyframe: true,
                gen,
                data: vec![1].into(),
            },
            5.0,
        );
        let (_, saved) = rb.snapshot_window(1.1, 1.4).unwrap();
        assert!((saved[0].duration_secs - 0.4).abs() < 1e-6);
        assert_eq!(rb.buffered_range(1.0..2.0), Some(1.0..1.8));
    }

    #[test]
    #[ignore = "requires a still desktop and a live AV1 encoder"]
    fn live_skip_unchanged_frames() {
        let dir = tempdir().unwrap();
        let mut settings = Settings::default();
        settings.clip_mode = "video".into();
        settings.video_format = "av1".into();
        settings.video_resolution = "1080p".into();
        settings.video_fps = 30;
        settings.skip_unchanged_frames = true;
        let audio = AudioRecorder::new(Some(15.0));
        let video = VideoRecorder::new(audio.epoch(), &settings);
        video.sync(true, &settings);
        let mic = recorder::SourceKey::mic("");
        // One second of sound in the middle of an otherwise silent still screen.
        let silence = vec![0.0_f32; SR as usize / 20];
        let tone: Vec<_> = (0..silence.len())
            .map(|i| 0.25 * (std::f32::consts::TAU * 440.0 * i as f32 / SR as f32).sin())
            .collect();
        for _ in 0..160 {
            let block = if (3.0..4.0).contains(&audio.now_secs()) {
                &tone
            } else {
                &silence
            };
            audio.feed(&mic, block, 1, 15.0, None);
            std::thread::sleep(Duration::from_millis(50));
        }
        let end = audio.now_secs();
        let (_, packets) = video.ring.lock().snapshot_window(0.0, end).unwrap();
        println!(
            "{} packets at {:.2}s, {} keys, longest hold {:.3}s, encoder {}",
            packets.len(),
            end,
            packets.iter().filter(|p| p.is_keyframe).count(),
            packets.iter().map(|p| p.duration_secs).fold(0.0, f64::max),
            video.status().encoder_name
        );
        let (path, _) = video
            .save_clip_window(
                &audio,
                &settings,
                0.0,
                end,
                Some(dir.path()),
                "test",
                "Still",
            )
            .unwrap()
            .unwrap();
        assert!(packets
            .windows(2)
            .all(|pair| pair[0].pts_secs < pair[1].pts_secs));
        assert!(video.buffered_seconds(None) > 6.0);
        settings.skip_unchanged_frames = false;
        video.sync(true, &settings);
        std::thread::sleep(Duration::from_secs(1));
        let (_, resumed) = video
            .ring
            .lock()
            .snapshot_window(0.0, audio.now_secs())
            .unwrap();
        video.stop();
        assert!(resumed.len() >= packets.len() + 20);
        assert!(packets.iter().any(|p| p.duration_secs > 0.2));
        assert!(extract_video_thumbnail(Path::new(&path), 320).is_some());
        let decoded = std::process::Command::new(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("native/ffmpeg/ffmpeg.exe"),
        )
        .args([
            "-v", "error", "-i", &path, "-vn", "-ac", "1", "-ar", "48000", "-f", "s16le", "pipe:1",
        ])
        .output()
        .unwrap();
        assert!(
            decoded.status.success(),
            "{}",
            String::from_utf8_lossy(&decoded.stderr)
        );
        let mut audible = decoded
            .stdout
            .chunks_exact(2)
            .enumerate()
            .filter(|(_, b)| i16::from_le_bytes([b[0], b[1]]).unsigned_abs() > 1000)
            .map(|(i, _)| i as f64 / 48000.0 + packets[0].pts_secs);
        let first = audible.next().expect("missing sound during still picture");
        let last = audible.last().unwrap();
        println!("Decoded tone at {first:.3}..{last:.3}s");
        assert!((first - 3.0).abs() < 0.15 && (last - 4.0).abs() < 0.15);
        assert!(
            packets.iter().any(|p| p.pts_secs < last
                && p.pts_secs + p.duration_secs > first
                && p.duration_secs > 0.2),
            "expected a held image during the tone"
        );
    }

    #[test]
    fn test_ring_buffer_keyframe_alignment_and_eviction() {
        let mut rb = VideoRingBuffer::default();
        let gen = rb.start_stream(
            VideoCodec::H264,
            640,
            360,
            30,
            2_000_000,
            vec![0, 0, 0, 1, 0x67],
            Vec::new(),
        );
        // Push 5 seconds of 1-sec GOPs (2 packets per sec for test)
        for s in 0..10 {
            let pts = s as f64 * 0.5;
            rb.push(
                EncodedPacket {
                    pts_secs: pts,
                    duration_secs: 0.5,
                    is_keyframe: s % 2 == 0,
                    gen,
                    data: vec![1u8; 100].into(),
                },
                3.0,
            );
        }
        // Snapshot [2.3, 4.5] should snap back to keyframe at 2.0
        let (_, slice) = rb.snapshot_window(2.3, 4.5).unwrap();
        assert!(slice[0].is_keyframe);
        assert!((slice[0].pts_secs - 2.0).abs() < 1e-6);
        assert!(slice.last().unwrap().pts_secs <= 4.5);
    }

    #[test]
    fn stalled_gop_cannot_turn_a_forty_second_clip_into_sixty_five() {
        let mut rb = VideoRingBuffer::default();
        let gen = rb.start_stream(VideoCodec::Av1, 1920, 1080, 30, 4_400_000, vec![], vec![]);
        for (pts_secs, is_keyframe) in [
            (0., true),
            (25., false),
            (33., false),
            (35., true),
            (60., false),
            (64.9, false),
            (65., true),
        ] {
            rb.push(
                EncodedPacket {
                    pts_secs,
                    duration_secs: 1. / 30.,
                    is_keyframe,
                    gen,
                    data: vec![1].into(),
                },
                90.,
            );
        }
        assert!(rb.snapshot_window(25., 35.).is_none());
        let (_, packets) = rb.snapshot_window(25., 65.).unwrap();
        assert_eq!(packets.first().unwrap().pts_secs, 35.);
        assert_eq!(packets.last().unwrap().pts_secs, 65.);
        assert_eq!(rb.snapshot_window(36., 65.).unwrap().1[0].pts_secs, 35.);
    }

    #[test]
    fn test_stalled_buffer_does_not_grow_or_save_stale_video() {
        let mut rb = VideoRingBuffer::default();
        let gen = rb.start_stream(VideoCodec::H264, 640, 360, 30, 2_000_000, vec![], vec![]);
        for (pts_secs, is_keyframe) in [(0.0, false), (0.5, true), (1.0, false)] {
            rb.push(
                EncodedPacket {
                    pts_secs,
                    duration_secs: 0.5,
                    is_keyframe,
                    gen,
                    data: vec![1].into(),
                },
                10.0,
            );
        }
        assert_eq!(rb.buffered_seconds(5.0), 1.0);
        assert_eq!(rb.buffered_range(1.0..5.0), Some(1.0..1.5));
        assert!(rb.snapshot_window(1.5, 5.0).is_none());
    }

    #[test]
    fn six_minute_lookback_keeps_max_quality_packets_during_forward_capture() {
        let mut s = Settings::default();
        s.audio_clip_length = 360;
        s.video_bitrate_mbps = 25;
        let cfg = VideoCaptureConfig::from_settings(&s);
        assert_eq!(cfg.keep_secs, 360);
        let mut ring = VideoRingBuffer::default();
        let gen = ring.start_stream(VideoCodec::H264, 1920, 1080, 60, 25_000_000, vec![], vec![]);
        let data = spill::PacketData::from(vec![0; 25_000_000 / 8]);
        for second in 0..430 {
            if second == 370 {
                ring.retain_since = Some(10.0);
            }
            ring.push(
                EncodedPacket {
                    pts_secs: second as f64,
                    duration_secs: 1.0,
                    is_keyframe: true,
                    gen,
                    data: data.clone(),
                },
                cfg.keep_secs as f64 + VIDEO_BUFFER_MARGIN,
            );
        }
        let (_, packets) = ring.snapshot_window(10.0, 430.0).unwrap();
        assert_eq!(packets.len(), 420);
        assert!(packets[0].data.shares(&data));
    }

    #[test]
    fn incremental_writer_accepts_live_packets_and_rejects_stream_changes() {
        let _com = com_init_mta();
        ensure_mf_started();
        let dir = tempdir().unwrap();
        let path = dir.path().join("incremental.mp4");
        let mut enc = MfVideoEncoder::new_software_h264(320, 180, 30, 1_500_000).unwrap();
        let mut writer: Option<Mp4Writer> = None;
        let stop = AtomicBool::new(false);
        let mut sent = 0;
        for frame in 0..90 {
            let mut pixels = vec![128; 320 * 180 * 3 / 2];
            pixels[..320 * 180].fill(32 + frame);
            let packets = enc
                .encode_frame(
                    Nv12Frame::CpuBuffer(pixels),
                    f64::from(frame) / 30.,
                    1. / 30.,
                    &stop,
                )
                .unwrap();
            for (pts, duration_secs, is_keyframe, bytes, headers) in packets {
                let packet = EncodedPacket {
                    pts_secs: pts + 60.,
                    duration_secs,
                    is_keyframe,
                    gen: 7,
                    data: bytes.into(),
                };
                if writer.is_none() {
                    if !is_keyframe {
                        continue;
                    }
                    let meta = StreamMeta {
                        gen: 7,
                        codec: VideoCodec::H264,
                        width: 320,
                        height: 180,
                        fps: 30,
                        bitrate_bps: 1_500_000,
                        sps_pps: headers.unwrap_or_else(|| enc.sps_pps.clone()),
                        user_data: enc.user_data.clone(),
                    };
                    writer = Some(Mp4Writer::open(&path, &meta, packet.pts_secs, true).unwrap());
                }
                let sink = writer.as_mut().unwrap();
                if sent == 0 {
                    assert_eq!(sink.video_time(&packet), 0);
                    assert!(sink
                        .write_video(&EncodedPacket {
                            gen: 8,
                            ..packet.clone()
                        })
                        .is_err());
                    assert!(sink.write_audio(&[1]).is_err());
                }
                sink.write_video(&packet).unwrap();
                // Uneven PCM blocks exercise cumulative timestamps without a whole-session mix.
                sink.write_audio(&[0; 799 * CHANNELS]).unwrap();
                sink.write_audio(&[0; 801 * CHANNELS]).unwrap();
                sent += 1;
            }
        }
        let sink = writer.unwrap();
        assert!(sent >= 60);
        assert_eq!(sink.audio_frames, sent * 1600);
        sink.finish().unwrap();
        enc.shutdown();
        assert_eq!(crate::core::edit::trim_frame_count(&path, 0., 1.), Some(30));
        assert_eq!(extract_video_thumbnail(&path, 160).unwrap().height, 90);
    }

    #[test]
    fn test_mf_encode_mux_mp4_and_thumbnail() {
        let _com = com_init_mta();
        ensure_mf_started();

        let w = 320u32;
        let h = 180u32;
        let fps = 30u32;
        let bitrate = 1_500_000u32;

        let mut enc = MfVideoEncoder::new_software_h264(w, h, fps, bitrate)
            .expect("Windows software H.264 MFT should be available");
        let stop = AtomicBool::new(false);
        let mut rb = VideoRingBuffer::default();
        let gen = rb.start_stream(
            VideoCodec::H264,
            w,
            h,
            fps,
            bitrate,
            enc.sps_pps.clone(),
            enc.user_data.clone(),
        );

        // Feed 45 frames (1.5 seconds) of synthetic NV12 frames
        let frame_dur = 1.0 / (fps as f64);
        for i in 0..45u32 {
            let mut nv12 = vec![0u8; (w * h * 3 / 2) as usize];
            let luma = 40 + ((i * 4) as u8);
            for b in &mut nv12[..(w * h) as usize] {
                *b = luma;
            }
            for b in &mut nv12[(w * h) as usize..] {
                *b = 128;
            }
            let out = enc
                .encode_frame(
                    Nv12Frame::CpuBuffer(nv12),
                    i as f64 * frame_dur,
                    frame_dur,
                    &stop,
                )
                .expect("encode frame");
            for (pts, dur, kf, bytes, sp) in out {
                if let Some(s) = sp {
                    rb.update_sps_pps(gen, s);
                }
                rb.push(
                    EncodedPacket {
                        pts_secs: pts,
                        duration_secs: dur,
                        is_keyframe: kf,
                        gen,
                        data: bytes.into(),
                    },
                    10.0,
                );
            }
        }
        enc.shutdown();

        let (meta, packets) = rb
            .snapshot_window(0.0, 2.0)
            .expect("ring buffer should have encoded H.264 packets");
        assert!(!packets.is_empty());

        // 1.5s of stereo 48 kHz sine tone PCM
        let total_frames = (SR as usize * 3) / 2;
        let mut pcm = Vec::with_capacity(total_frames * CHANNELS);
        for n in 0..total_frames {
            let s = ((n as f32 * 440.0 * std::f32::consts::TAU / SR as f32).sin() * 8000.0) as i16;
            pcm.push(s);
            pcm.push(s);
        }

        let dir = tempdir().unwrap();
        let out_mp4 = dir.path().join("test_clip.mp4");
        mux_mp4(&out_mp4, &meta, &packets, Some(&pcm), packets[0].pts_secs)
            .expect("mux_mp4 should succeed");

        // Use real recorder output to verify the editor understands MF timing.
        let count = crate::core::edit::trim_frame_count;
        assert_eq!(count(&out_mp4, 0., 1.), Some(30));
        assert_eq!(count(&out_mp4, 0.1, 1.), None);
        assert_eq!(count(&out_mp4, 0., 0.99), Some(30));
        let file_meta = fs::metadata(&out_mp4).expect("mp4 file created");
        assert!(
            file_meta.len() > 2048,
            "mp4 size should be > 2KB, got {}",
            file_meta.len()
        );

        let thumb = extract_video_thumbnail(&out_mp4, 160)
            .expect("extract_video_thumbnail should decode a frame from our mp4");
        assert_eq!(thumb.width, 160);
        assert_eq!(thumb.height, 90);
        assert_eq!(thumb.rgba.len(), 160 * 90 * 4);
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn live_diagnostics_match_encoded_frames() {
        let mut settings = Settings::default();
        if let Ok(display) = std::env::var("CLIP_IT_TEST_DISPLAY") {
            settings.video_monitor = display.parse().expect("1-based display number");
        }
        settings.clip_mode = "video".into();
        settings.video_resolution = "720p".into();
        settings.video_fps = 60;
        settings.skip_unchanged_frames = false;
        let audio = AudioRecorder::new(Some(10.0));
        let video = VideoRecorder::new(audio.epoch(), &settings);
        video.sync(true, &settings);
        let deadline = Instant::now() + Duration::from_secs(20);
        let diag = loop {
            let diag = video.diagnostics();
            if diag.status.active && diag.status.output_fps.is_some() && diag.buffered_secs >= 3.5 {
                break diag;
            }
            if diag.status.restarts >= 5 || Instant::now() >= deadline {
                video.stop();
                panic!("No stable live capture sample: {diag:?}");
            }
            std::thread::sleep(Duration::from_millis(200));
        };
        let now = audio.now_secs();
        let snapshot = video.ring.lock().snapshot_window(now - 3.0, now);
        video.stop();
        assert!(diag.status.active, "{:?}", diag.status.error);
        let (_, packets) = snapshot.expect("encoded packets");
        let span = packets.last().unwrap().pts_secs - packets[0].pts_secs;
        let measured = (packets.len() - 1) as f64 / span;
        let worst_gap = packets
            .windows(2)
            .map(|p| p[1].pts_secs - p[0].pts_secs)
            .fold(0.0, f64::max);
        println!(
            "Desktop copies: {}, overwritten before use: {}, longest packet gap: {:.2} ms",
            diag.status.fresh_frames,
            diag.status.overwritten_frames,
            worst_gap * 1000.0
        );
        assert_eq!(diag.status.overwritten_frames, 0);
        println!(
            "{}\nTimestamp rate: {measured:.1} fps",
            diag.status.report(diag.codec).join("\n")
        );
        assert!((diag.status.output_fps.unwrap() - measured).abs() < measured * 0.1);
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and AV1 hardware encoder"]
    fn live_av1_retains_history_across_capture_loss() {
        let dir = tempdir().unwrap();
        let mut settings = Settings::default();
        settings.clip_mode = "video".into();
        settings.video_resolution = "1080p".into();
        settings.video_format = "av1".into();
        settings.video_fps = 30;
        settings.audio_clip_length = 35;
        settings.audio_clip_forward = 5;
        let audio = AudioRecorder::new(Some(45.0));
        let video = VideoRecorder::new(audio.epoch(), &settings);
        video.sync(true, &settings);
        let mic = recorder::SourceKey::mic("");
        let block = vec![0.1_f32; SR as usize / 20];
        let mut losses = [3., 4., 34., 35., 36.].into_iter().peekable();
        while audio.now_secs() < 41.0 {
            if audio.now_secs() >= 36. {
                video.set_retain_since(Some(1.));
            }
            if losses.next_if(|at| audio.now_secs() >= *at).is_some() {
                video.status.lock().inject_loss = true;
            }
            audio.feed(&mic, &block, 1, 45.0, None);
            std::thread::sleep(Duration::from_millis(50));
        }
        let now = audio.now_secs();
        video.sync_with_defer_clear(false, true, &settings);
        let status = video.status();
        let ring = video.ring.lock();
        let (meta, packets) = ring.snapshot_window(now - 40., now).expect("video history");
        drop(ring);
        println!(
            "{} frames, {:.2}..{:.2}s, encoder: {}, restarts: {}, reconnects: {}",
            packets.len(),
            packets[0].pts_secs,
            packets.last().unwrap().pts_secs,
            status.encoder_name,
            status.restarts,
            status.reconnections
        );
        println!("Fresh frames delivered: {}", status.fresh_frames);
        assert_eq!(meta.codec, VideoCodec::Av1);
        assert!(status.reconnections >= 5);
        assert_eq!(status.restarts, 0);
        assert!(packets[0].pts_secs < 2. && packets.last().unwrap().pts_secs > now - 1.);
        assert!(packets.len() > 1050);
        let saved = video
            .save_clip_window(
                &audio,
                &settings,
                now - 40.,
                now,
                Some(dir.path()),
                "voice",
                "TestGame",
            )
            .unwrap()
            .unwrap();
        assert!(saved.1 >= 39);
        let result =
            Command::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("native/ffmpeg/ffmpeg.exe"))
                .creation_flags(0x08000000)
                .args(["-hide_banner", "-xerror", "-i", &saved.0, "-f", "null", "-"])
                .output()
                .unwrap();
        let report = String::from_utf8_lossy(&result.stderr);
        println!(
            "{}",
            report
                .lines()
                .find(|line| line.contains("Duration:"))
                .unwrap_or_default()
        );
        assert!(result.status.success(), "{report}");
    }

    #[test]
    #[ignore]
    fn test_live_screen_capture_and_save_mp4() {
        let dir = tempdir().unwrap();
        let mut settings = Settings::default();
        settings.clip_mode = "video".into();
        settings.video_resolution = "720p".into();
        settings.video_fps = 30;
        settings.audio_clip_length = 5;
        settings.audio_clip_forward = 0;

        let audio = AudioRecorder::new(Some(10.0));
        let video = VideoRecorder::new(audio.epoch(), &settings);
        video.sync(true, &settings);

        // Feed 2 seconds of stereo tone into AudioRecorder while live screen capture runs
        let mic = recorder::SourceKey::mic("");
        let block = vec![0.1_f32; SR as usize / 20];
        for _ in 0..45 {
            audio.feed(&mic, &block, 1, 10.0, None);
            std::thread::sleep(Duration::from_millis(50));
        }

        let st = video.status();
        println!(
            "Live video status: active={}, encoder='{}', {}x{} @ {} fps, buffered={:.2}s, err={:?}",
            st.active,
            st.encoder_name,
            st.width,
            st.height,
            st.fps,
            video.buffered_seconds(None),
            st.error
        );
        assert!(
            st.active,
            "expected active screen capture, err={:?}",
            st.error
        );
        assert!(video.buffered_seconds(None) > 0.5);

        let now = audio.now_secs();
        let saved = video
            .save_clip_window(
                &audio,
                &settings,
                (now - 2.0).max(0.0),
                now,
                Some(dir.path()),
                "laughter",
                "TestGame",
            )
            .expect("save_clip_window should succeed")
            .expect("should produce mp4 path");
        println!("Saved live clip: {} ({} s)", saved.0, saved.1);
        let p = Path::new(&saved.0);
        assert!(p.is_file());
        let len = fs::metadata(p).unwrap().len();
        println!("MP4 file size: {} bytes", len);
        assert!(len > 4096);

        let thumb = extract_video_thumbnail(p, 320).expect("thumbnail from live mp4");
        println!("Decoded live thumbnail: {}x{}", thumb.width, thumb.height);
        assert!(thumb.width > 0 && thumb.height > 0);

        video.stop();
    }

    /// Live check on this PC: each frame rate this display supports is recorded at that
    /// rate, and higher choices are capped to the display.
    #[test]
    #[ignore]
    fn test_live_high_frame_rates_follow_the_display() {
        use windows::Win32::Foundation::FILETIME;
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        fn cpu_secs() -> f64 {
            let (mut c, mut e, mut k, mut u) = Default::default();
            unsafe {
                GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u).unwrap()
            };
            let t = |f: FILETIME| {
                ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 1e7
            };
            t(k) + t(u)
        }
        let hz = winutil::monitor_refresh_hz(1);
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
        println!("Display 1 refresh: {hz} Hz");
        for want in [60, 120, 240, 360] {
            let mut settings = Settings::default();
            settings.clip_mode = "video".into();
            settings.video_resolution = "1080p".into();
            settings.video_fps = want;
            settings.audio_clip_length = 5;
            let audio = AudioRecorder::new(Some(10.0));
            let video = VideoRecorder::new(audio.epoch(), &settings);
            video.sync(true, &settings);
            std::thread::sleep(Duration::from_secs(2));
            let (cpu0, wall0) = (cpu_secs(), Instant::now());
            std::thread::sleep(Duration::from_secs(3));
            let cpu = (cpu_secs() - cpu0) / wall0.elapsed().as_secs_f64() / cores * 100.0;
            let st = video.status();
            assert!(
                st.active,
                "{want} fps: capture inactive, err={:?}",
                st.error
            );
            let now = audio.now_secs();
            let (_, packets) = video
                .ring
                .lock()
                .snapshot_window(now - 3.0, now)
                .expect("packets");
            let span = packets.last().unwrap().pts_secs - packets[0].pts_secs;
            let measured = (packets.len() - 1) as f64 / span;
            let expected = config::capture_fps(want, hz);
            println!(
                "asked {want:>3} fps -> recording {:>3} fps ({}), measured {measured:.1} fps, app CPU {cpu:.2}% of PC",
                st.fps, st.encoder_name
            );
            assert_eq!(st.fps, expected);
            assert!(
                (measured - expected as f64).abs() < expected as f64 * 0.1,
                "{want} fps: measured {measured:.1}"
            );
            let dir = tempdir().unwrap();
            let (path, _) = video
                .save_clip_window(
                    &audio,
                    &settings,
                    now - 3.0,
                    now,
                    Some(dir.path()),
                    "laughter",
                    "Test",
                )
                .expect("save")
                .expect("mp4");
            let ffmpeg = Path::new(env!("CARGO_MANIFEST_DIR")).join("native/ffmpeg/ffmpeg.exe");
            if ffmpeg.is_file() {
                let out = std::process::Command::new(ffmpeg)
                    .args(["-hide_banner", "-i", &path])
                    .output()
                    .unwrap();
                let info = String::from_utf8_lossy(&out.stderr);
                let stream = info
                    .lines()
                    .find(|l| l.contains("Video:"))
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                let file_fps: f64 = stream
                    .split(", ")
                    .find_map(|part| part.strip_suffix(" fps"))
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(0.0);
                println!(
                    "  saved MP4 plays at {file_fps} fps ({} bytes)",
                    fs::metadata(&path).unwrap().len()
                );
                assert!(
                    (file_fps - expected as f64).abs() < expected as f64 * 0.05,
                    "{stream}"
                );
            }
            video.stop();
        }
    }

    #[test]
    fn stalled_manual_writer_keeps_unsaved_packets_after_highlight_finishes() {
        let mut ring = VideoRingBuffer::default();
        ring.manual_since = Some(2.0);
        ring.retain_since = Some(0.0);
        for t in 0..30 {
            if t == 10 {
                ring.retain_since = None;
            }
            ring.push(
                EncodedPacket {
                    gen: 1,
                    pts_secs: t as f64,
                    duration_secs: 1.0,
                    is_keyframe: true,
                    data: vec![0; 64].into(),
                },
                5.0,
            );
        }
        assert_eq!(ring.head_seq, 2);
        ring.manual_since = None;
        ring.push(
            EncodedPacket {
                gen: 1,
                pts_secs: 30.0,
                duration_secs: 1.0,
                is_keyframe: true,
                data: vec![0; 64].into(),
            },
            5.0,
        );
        assert_eq!(ring.head_seq, 25);
    }

    #[test]
    fn test_video_ring_retain_since_preserves_early_keyframes_and_config_sizing() {
        let mut s = Settings::default();
        s.audio_clip_length = 60;
        s.audio_clip_forward = 0;
        s.auto_clip = true;
        s.clip_delay = 15.0;
        s.max_wait = 120.0;
        let cfg = VideoCaptureConfig::from_settings(&s);
        assert_eq!(
            cfg.keep_secs, 60,
            "idle capture should not reserve the wait time"
        );
        s.audio_clip_forward = 60;
        s.max_wait = 0.0;
        assert_eq!(VideoCaptureConfig::from_settings(&s).keep_secs, 60);

        let mut ring = VideoRingBuffer::default();
        let gen = ring.start_stream(
            VideoCodec::H264,
            1280,
            720,
            30,
            8_000_000,
            vec![0, 0, 0, 1, 0x67],
            Vec::new(),
        );
        ring.retain_since = Some(0.0);

        // Push 100s of 1-second GOPs while keep_secs is only 20s
        for sec in 0..100 {
            ring.push(
                EncodedPacket {
                    pts_secs: sec as f64,
                    duration_secs: 1.0,
                    is_keyframe: true,
                    gen,
                    data: vec![0u8; 64].into(),
                },
                20.0,
            );
        }

        let (_, snap) = ring
            .snapshot_window(0.0, 10.0)
            .expect("pinned early video GOPs must remain available");
        assert!((snap.first().unwrap().pts_secs - 0.0).abs() < 1e-6);
        assert!(snap.last().unwrap().pts_secs >= 10.0);

        // Unpinning allows eviction on subsequent pushes
        ring.retain_since = None;
        ring.push(
            EncodedPacket {
                pts_secs: 100.0,
                duration_secs: 1.0,
                is_keyframe: true,
                gen,
                data: vec![0u8; 64].into(),
            },
            20.0,
        );
        assert!(ring.snapshot_window(0.0, 10.0).is_none());
    }

    #[test]
    fn test_video_ring_keyframe_index_tracks_leading_non_kf_and_evictions() {
        let mut ring = VideoRingBuffer::default();
        let gen = ring.start_stream(
            VideoCodec::H264,
            1280,
            720,
            60,
            8_000_000,
            vec![0, 0, 0, 1, 0x67],
            Vec::new(),
        );
        // Leading non-keyframe packets before first keyframe
        for i in 0..3 {
            ring.push(
                EncodedPacket {
                    pts_secs: i as f64 * 0.5,
                    duration_secs: 0.5,
                    is_keyframe: false,
                    gen,
                    data: vec![1u8; 32].into(),
                },
                5.0,
            );
        }
        assert!(ring.buffered_range(0.0..5.0).is_none());

        // Push 10 seconds of 1-second GOPs (2 packets per GOP) with keep_secs = 4.0
        for step in 3..23 {
            ring.push(
                EncodedPacket {
                    pts_secs: step as f64 * 0.5,
                    duration_secs: 0.5,
                    is_keyframe: step % 2 == 1,
                    gen,
                    data: vec![2u8; 64].into(),
                },
                4.0,
            );
        }

        // Verify keyframe_seqs matches actual keyframes in packets
        let expected_kf_indices: Vec<usize> = ring
            .packets
            .iter()
            .enumerate()
            .filter(|(_, p)| p.is_keyframe)
            .map(|(i, _)| i)
            .collect();
        let tracked_kf_indices: Vec<usize> = ring
            .keyframe_seqs
            .iter()
            .map(|&seq| (seq - ring.head_seq) as usize)
            .collect();
        assert_eq!(tracked_kf_indices, expected_kf_indices);
        assert_eq!(tracked_kf_indices.first(), Some(&0));

        let range = ring.buffered_range(0.0..20.0).expect("buffered range");
        assert!((range.start - ring.packets[0].pts_secs).abs() < 1e-6);

        let (_, snap) = ring.snapshot_window(8.0, 11.0).expect("snapshot");
        assert!(snap.first().unwrap().is_keyframe);
        assert!(snap.first().unwrap().pts_secs <= 8.0);
        assert!(snap.last().unwrap().pts_secs <= 11.0);

        ring.clear();
        assert!(ring.keyframe_seqs.is_empty());
        assert_eq!(ring.head_seq, 0);
    }

    #[test]
    fn frame_pacer_creates_high_res_timer_and_sleeps_cleanly() {
        let pacer = FramePacer::new();
        assert!(
            pacer.timer.is_some() || pacer.period_ms.is_some(),
            "FramePacer should acquire a high-res timer or 1ms period guard"
        );
        // Zero duration returns immediately.
        let t0 = Instant::now();
        pacer.sleep(Duration::ZERO);
        assert!(t0.elapsed() < Duration::from_millis(2));

        // 4ms sleep (240 FPS cadence) completes cleanly without stalling to 15.6ms.
        let mut samples = Vec::new();
        for _ in 0..5 {
            let start = Instant::now();
            pacer.sleep(Duration::from_millis(4));
            samples.push(start.elapsed());
        }
        samples.sort();
        let median = samples[samples.len() / 2];
        assert!(
            median >= Duration::from_millis(3) && median < Duration::from_millis(10),
            "unexpected median 4ms sleep duration: {:?}",
            median
        );
    }

    #[test]
    fn repeated_capture_failures_back_off_instead_of_hammering_the_display() {
        assert_eq!(reconnect_delay(2), Duration::from_millis(300));
        assert_eq!(reconnect_delay(100), Duration::from_secs(5));
        assert!((0..20).all(|n| reconnect_delay(n) <= reconnect_delay(n + 1)));
        assert_eq!(rebuild_delay(0), Duration::from_millis(500));
        assert_eq!(rebuild_delay(u32::MAX), Duration::from_secs(5));
        assert!((0..20).all(|n| rebuild_delay(n) <= rebuild_delay(n + 1)));
    }

    #[test]
    fn classifies_capture_denied_hresults_and_suppresses_health_restart_when_blocked() {
        assert!(is_capture_denied(E_ACCESSDENIED));
        assert!(is_capture_denied(DXGI_ERROR_ACCESS_DENIED));
        // Unsupported means the display mode or GPU, not an app blocking capture.
        assert!(!is_capture_denied(
            windows::Win32::Graphics::Dxgi::DXGI_ERROR_UNSUPPORTED
        ));
        assert!(!is_capture_denied(DXGI_ERROR_ACCESS_LOST));
        assert!(!is_capture_denied(DXGI_ERROR_INVALID_CALL));

        assert!(matches!(
            duplication_error(windows::core::Error::from_hresult(E_ACCESSDENIED)),
            CaptureErr::ProtectedDenied(_)
        ));
        assert!(matches!(
            duplication_error(windows::core::Error::from_hresult(DXGI_ERROR_ACCESS_DENIED)),
            CaptureErr::ProtectedDenied(_)
        ));
        assert!(matches!(
            duplication_error(windows::core::Error::from_hresult(DXGI_ERROR_ACCESS_LOST)),
            CaptureErr::AccessLost
        ));

        let recorder = VideoRecorder::new(Instant::now(), &Settings::default());
        recorder.status.lock().blocked = Some(CaptureBlock {
            app: None,
            reason: "Protected content".into(),
        });
        let (stopped, unhealthy, _) = recorder.check_output(true);
        assert!(!stopped);
        assert!(!unhealthy);
    }

    #[test]
    fn mf_thumbnail_handles_non_16_aligned_portrait_widths_without_skew() {
        let ffmpeg = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("native")
            .join("ffmpeg")
            .join("ffmpeg.exe");
        assert!(ffmpeg.is_file(), "bundled slim ffmpeg missing");

        // 270x480 is a 9:16 portrait clip whose width (270) is NOT divisible by 16 (270 % 16 == 14),
        // triggering Media Foundation's 272/288 padded surface stride on decode.
        // Paint left half bright red and right half bright blue so any row-stride skew shows up immediately.
        let tmp = tempfile::tempdir().unwrap();
        let mp4 = tmp.path().join("portrait_270x480.mp4");
        let status = Command::new(&ffmpeg)
            .creation_flags(0x08000000)
            .args([
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=270x480:rate=10:duration=1",
                "-vf",
                "drawbox=x=0:y=0:w=135:h=480:color=0xff0000:t=fill,drawbox=x=135:y=0:w=135:h=480:color=0x0000ff:t=fill",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&mp4)
            .status()
            .expect("building 270x480 portrait mp4 with slim ffmpeg");
        assert!(
            status.success() && mp4.is_file(),
            "portrait mp4 build failed"
        );

        let thumb = extract_video_thumbnail_mf(&mp4, 480)
            .expect("Media Foundation thumbnail decode failed");
        assert_eq!(
            thumb.width, 270,
            "visible width should match 270, not padded surface"
        );
        assert_eq!(thumb.height, 480);

        // Verify left quarter is strongly red and right quarter is strongly blue at top, middle, and bottom.
        for y in [20usize, 240, 460] {
            let left_off = (y * thumb.width + 60) * 4;
            let (lr, lg, lb) = (
                thumb.rgba[left_off],
                thumb.rgba[left_off + 1],
                thumb.rgba[left_off + 2],
            );
            assert!(
                lr > 180 && lb < 80 && lg < 80,
                "row {y} left pixel skewed/wrong color: ({lr}, {lg}, {lb})"
            );
            let right_off = (y * thumb.width + 210) * 4;
            let (rr, rg, rb) = (
                thumb.rgba[right_off],
                thumb.rgba[right_off + 1],
                thumb.rgba[right_off + 2],
            );
            assert!(
                rb > 180 && rr < 80 && rg < 80,
                "row {y} right pixel skewed/wrong color: ({rr}, {rg}, {rb})"
            );
        }
    }
}
