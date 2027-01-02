//! Native Windows event-driven WASAPI audio capture (microphone + speaker loopback)
//! and WASAPI playback (for notification chimes).
//!

use std::collections::{HashMap, HashSet};
use std::mem::ManuallyDrop;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use windows::core::{implement, Interface, GUID};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE, S_OK, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, ActivateAudioInterfaceAsync, AudioSessionStateActive,
    AudioSessionStateExpired, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, IAudioRenderClient, IAudioSessionControl2,
    IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, DEVICE_STATE_ACTIVE,
    PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
};

const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;
// {00000003-0000-0010-8000-00AA00389B71}
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);
use windows::Win32::System::Com::StructuredStorage::{
    PropVariantToStringAlloc, PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, IAgileObject, IAgileObject_Impl, BLOB,
    CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::Variant::VT_BLOB;

pub const CAPTURE_SR: u32 = 48_000;

#[derive(Debug, Clone)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default)]
pub struct AudioDeviceList {
    pub mics: Vec<String>,
    pub speakers: Vec<String>,
    pub default_speaker: String,
}

pub fn com_init_thread() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

fn create_enumerator() -> Result<IMMDeviceEnumerator> {
    com_init_thread();
    unsafe {
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            .context("CoCreateInstance(MMDeviceEnumerator)")
    }
}

fn device_id(dev: &IMMDevice) -> Result<String> {
    unsafe {
        let pw = dev.GetId()?;
        let s = pw.to_string().unwrap_or_default();
        CoTaskMemFree(Some(pw.0 as *const _));
        Ok(s)
    }
}

fn device_friendly_name(dev: &IMMDevice) -> Result<String> {
    unsafe {
        let store = dev.OpenPropertyStore(STGM_READ)?;
        let pv = store.GetValue(&PKEY_Device_FriendlyName)?;
        let pw = PropVariantToStringAlloc(&pv)?;
        let name = pw.to_string().unwrap_or_default();
        CoTaskMemFree(Some(pw.0 as *const _));
        Ok(name)
    }
}

fn list_flow(flow: windows::Win32::Media::Audio::EDataFlow) -> Result<Vec<AudioDeviceInfo>> {
    let enumerator = create_enumerator()?;
    unsafe {
        let collection = enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
        let count = collection.GetCount()?;
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            if let Ok(dev) = collection.Item(i) {
                if let (Ok(id), Ok(name)) = (device_id(&dev), device_friendly_name(&dev)) {
                    if !name.is_empty() {
                        out.push(AudioDeviceInfo { id, name });
                    }
                }
            }
        }
        Ok(out)
    }
}

pub fn list_devices() -> AudioDeviceList {
    let mics = list_flow(eCapture)
        .unwrap_or_default()
        .into_iter()
        .map(|d| d.name)
        .collect();
    let speakers = list_flow(eRender)
        .unwrap_or_default()
        .into_iter()
        .map(|d| d.name)
        .collect();
    let default_speaker = default_device_info(false)
        .map(|d| d.name)
        .unwrap_or_default();
    AudioDeviceList {
        mics,
        speakers,
        default_speaker,
    }
}

pub fn default_device_info(capture: bool) -> Result<AudioDeviceInfo> {
    let enumerator = create_enumerator()?;
    let flow = if capture { eCapture } else { eRender };
    unsafe {
        let dev = enumerator.GetDefaultAudioEndpoint(flow, eConsole)?;
        Ok(AudioDeviceInfo {
            id: device_id(&dev)?,
            name: device_friendly_name(&dev)?,
        })
    }
}

fn open_device_by_name(capture: bool, name: &str) -> Result<(IMMDevice, AudioDeviceInfo)> {
    let enumerator = create_enumerator()?;
    let flow = if capture { eCapture } else { eRender };
    unsafe {
        if name.is_empty() {
            let dev = enumerator.GetDefaultAudioEndpoint(flow, eConsole)?;
            let info = AudioDeviceInfo {
                id: device_id(&dev)?,
                name: device_friendly_name(&dev)?,
            };
            return Ok((dev, info));
        }
        let collection = enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
        let count = collection.GetCount()?;
        for i in 0..count {
            if let Ok(dev) = collection.Item(i) {
                if let Ok(n) = device_friendly_name(&dev) {
                    if n == name {
                        let id = device_id(&dev)?;
                        return Ok((dev, AudioDeviceInfo { id, name: n }));
                    }
                }
            }
        }
    }
    Err(anyhow!("audio device not found: {}", name))
}

fn make_float_format(sample_rate: u32, channels: u16) -> WAVEFORMATEXTENSIBLE {
    let block_align = channels * 4;
    let avg_bytes_per_sec = sample_rate * block_align as u32;
    let channel_mask = match channels {
        1 => 0x4, // FRONT_CENTER
        2 => 0x3, // FRONT_LEFT | FRONT_RIGHT
        _ => (1u32.checked_shl(channels as u32).unwrap_or(0)).wrapping_sub(1),
    };
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE_TAG,
            nChannels: channels,
            nSamplesPerSec: sample_rate,
            nAvgBytesPerSec: avg_bytes_per_sec,
            nBlockAlign: block_align,
            wBitsPerSample: 32,
            cbSize: 22,
        },
        Samples: windows::Win32::Media::Audio::WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: 32,
        },
        dwChannelMask: channel_mask,
        SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
    }
}

/// RAII wrapper for a Win32 event handle so early `?` returns never leak handles.
struct OwnedEvent(HANDLE);

impl OwnedEvent {
    fn new() -> Result<Self> {
        let h = unsafe { CreateEventW(None, false, false, None)? };
        Ok(Self(h))
    }

    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedEvent {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Whether Clip it!'s own sounds are kept out of the PC audio being recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LoopbackExclusionState {
    #[default]
    Standard,
    Active,
    NotDefaultDevice,
    Unavailable,
}

pub struct WasapiCapture {
    pub device: AudioDeviceInfo,
    pub channels: usize,
    pub mix_format: Option<(u32, u16)>,
    pub exclusion_state: LoopbackExclusionState,
    client: IAudioClient,
    capture: IAudioCaptureClient,
    event: Option<OwnedEvent>,
    is_loopback: bool,
    pending: Vec<f32>,
    last_packet: Instant,
}

#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct LoopbackActivationHandler {
    done: Arc<(Mutex<Option<windows::core::Result<IAudioClient>>>, Condvar)>,
}

impl IAgileObject_Impl for LoopbackActivationHandler_Impl {}

impl IActivateAudioInterfaceCompletionHandler_Impl for LoopbackActivationHandler_Impl {
    fn ActivateCompleted(
        &self,
        activateoperation: windows::core::Ref<'_, IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let res = (|| -> windows::core::Result<IAudioClient> {
            let op = activateoperation
                .as_ref()
                .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))?;
            let mut hr = windows::core::HRESULT(0);
            let mut iface = None;
            unsafe { op.GetActivateResult(&mut hr, &mut iface)? };
            hr.ok()?;
            let unk = iface.ok_or_else(|| {
                windows::core::Error::from(windows::Win32::Foundation::E_NOINTERFACE)
            })?;
            unk.cast::<IAudioClient>()
        })();
        let (lock, cv) = &*self.done;
        *lock.lock().unwrap() = Some(res);
        cv.notify_all();
        Ok(())
    }
}

/// Windows 10 (20348+) / Windows 11 process loopback: captures either only `target_pid` and
/// its descendants (`include == true`) or all audio except `target_pid`'s tree (`include == false`).
unsafe fn activate_process_loopback(target_pid: u32, include: bool) -> Result<IAudioClient> {
    let mode = if include {
        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE
    } else {
        PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE
    };
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: target_pid,
                ProcessLoopbackMode: mode,
            },
        },
    };
    // Wrap in ManuallyDrop so Drop never calls PropVariantClear on our stack-allocated params.
    let prop = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                        pBlobData: (&mut params as *mut AUDIOCLIENT_ACTIVATION_PARAMS) as *mut u8,
                    },
                },
            }),
        },
    });

    let done = Arc::new((Mutex::new(None), Condvar::new()));
    let handler: IActivateAudioInterfaceCompletionHandler = LoopbackActivationHandler {
        done: Arc::clone(&done),
    }
    .into();

    let _op = ActivateAudioInterfaceAsync(
        VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
        &IAudioClient::IID,
        Some(&*prop as *const PROPVARIANT),
        &handler,
    )?;

    let (lock, cv) = &*done;
    let mut guard = lock.lock().unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while guard.is_none() {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err(anyhow!("Process loopback activation timed out"));
        }
        let (g, _) = cv.wait_timeout(guard, rem).unwrap();
        guard = g;
    }
    guard
        .take()
        .unwrap()
        .context("Process loopback activation failed")
}

/// Returns `true` when this version of Windows supports WASAPI process loopback
/// (Windows 10 build 20348+ / Windows 11). Uses `RtlGetVersion` so it is instant,
/// never blocks the UI thread, and cannot latch transient audio-service errors.
pub fn process_loopback_supported() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        #[repr(C)]
        struct RtlOsVersionInfoW {
            dw_os_version_info_size: u32,
            dw_major_version: u32,
            dw_minor_version: u32,
            dw_build_number: u32,
            dw_platform_id: u32,
            sz_csd_version: [u16; 128],
        }
        #[link(name = "ntdll")]
        extern "system" {
            fn RtlGetVersion(lp_version_information: *mut RtlOsVersionInfoW) -> i32;
        }
        let mut info = RtlOsVersionInfoW {
            dw_os_version_info_size: std::mem::size_of::<RtlOsVersionInfoW>() as u32,
            dw_major_version: 0,
            dw_minor_version: 0,
            dw_build_number: 0,
            dw_platform_id: 0,
            sz_csd_version: [0; 128],
        };
        let status = unsafe { RtlGetVersion(&mut info) };
        status == 0
            && (info.dw_major_version > 10
                || (info.dw_major_version == 10 && info.dw_build_number >= 20348))
    })
}

/// An app that currently has an audio session on any active Windows output device.
#[derive(Debug, Clone)]
pub struct AudioSessionApp {
    pub exe: String,
    pub name: String,
    pub pids: Vec<u32>,
    pub active: bool,
}

/// Enumerate apps with current Windows audio sessions across all active render endpoints.
/// Expired sessions are skipped; active (currently playing) apps are sorted first.
pub fn list_audio_session_apps() -> Vec<AudioSessionApp> {
    let Ok(enumerator) = create_enumerator() else {
        return Vec::new();
    };
    let me = std::process::id();
    let mut by_exe: HashMap<String, AudioSessionApp> = HashMap::new();
    unsafe {
        let Ok(collection) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else {
            return Vec::new();
        };
        let count = collection.GetCount().unwrap_or(0);
        for i in 0..count {
            let Ok(dev) = collection.Item(i) else {
                continue;
            };
            let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                continue;
            };
            let Ok(sessions) = mgr.GetSessionEnumerator() else {
                continue;
            };
            let scount = sessions.GetCount().unwrap_or(0);
            for j in 0..scount {
                let Ok(ctrl) = sessions.GetSession(j) else {
                    continue;
                };
                let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                if ctrl2.IsSystemSoundsSession() == S_OK {
                    continue;
                }
                let Ok(state) = ctrl2.GetState() else {
                    continue;
                };
                if state == AudioSessionStateExpired {
                    continue;
                }
                let Ok(pid) = ctrl2.GetProcessId() else {
                    continue;
                };
                if pid == 0 || pid == me {
                    continue;
                }
                let path = super::winutil::process_path(pid);
                if path.is_empty() {
                    continue;
                }
                let exe = Path::new(&path)
                    .file_name()
                    .map(|f| f.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                if exe.is_empty()
                    || super::winutil::SYSTEM_EXES.contains(&exe.as_str())
                    || exe == "clip-it.exe"
                    || exe.starts_with("clip-it-dev")
                    || exe.starts_with("clip-it-preview")
                {
                    continue;
                }
                let is_active = state == AudioSessionStateActive;
                let entry = by_exe.entry(exe.clone()).or_insert_with(|| AudioSessionApp {
                    name: super::winutil::safe_app_label(&path, &exe),
                    exe,
                    pids: Vec::new(),
                    active: false,
                });
                if !entry.pids.contains(&pid) {
                    entry.pids.push(pid);
                }
                entry.active |= is_active;
            }
        }
    }
    let mut list: Vec<AudioSessionApp> = by_exe.into_values().collect();
    list.sort_by(|a, b| {
        b.active
            .cmp(&a.active)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    list
}

/// PIDs that currently have an *active* (playing) audio session on any active output device.
/// Does not call `OpenProcess`, so elevated/protected game processes are still included.
pub fn active_audio_pids() -> HashSet<u32> {
    let mut out = HashSet::new();
    let Ok(enumerator) = create_enumerator() else {
        return out;
    };
    let me = std::process::id();
    unsafe {
        let Ok(collection) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else {
            return out;
        };
        let count = collection.GetCount().unwrap_or(0);
        for i in 0..count {
            let Ok(dev) = collection.Item(i) else {
                continue;
            };
            let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                continue;
            };
            let Ok(sessions) = mgr.GetSessionEnumerator() else {
                continue;
            };
            let scount = sessions.GetCount().unwrap_or(0);
            for j in 0..scount {
                let Ok(ctrl) = sessions.GetSession(j) else {
                    continue;
                };
                let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                if ctrl2.IsSystemSoundsSession() == S_OK {
                    continue;
                }
                if ctrl2.GetState().ok() != Some(AudioSessionStateActive) {
                    continue;
                }
                if let Ok(pid) = ctrl2.GetProcessId() {
                    if pid != 0 && pid != me {
                        out.insert(pid);
                    }
                }
            }
        }
    }
    out
}

impl WasapiCapture {
    /// Open Windows 10 (20348+) / Windows 11 per-app process loopback capturing only
    /// `target_pid` and its child process tree.
    pub fn open_process_loopback(target_pid: u32, label: &str) -> Result<Self> {
        com_init_thread();
        unsafe {
            let mut client = activate_process_loopback(target_pid, true)?;
            let channels: u16 = 2;
            let fmt = make_float_format(CAPTURE_SR, channels);
            let flags = AUDCLNT_STREAMFLAGS_LOOPBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            let buffer_duration_100ns = 1_000_000i64;
            let ev_guard = OwnedEvent::new()?;
            let init_ev = client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                flags | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                buffer_duration_100ns,
                0,
                &fmt.Format as *const WAVEFORMATEX,
                None,
            );
            let event = if init_ev.is_ok() && client.SetEventHandle(ev_guard.raw()).is_ok() {
                Some(ev_guard)
            } else {
                drop(ev_guard);
                client = activate_process_loopback(target_pid, true)?;
                client
                    .Initialize(
                        AUDCLNT_SHAREMODE_SHARED,
                        flags,
                        buffer_duration_100ns,
                        0,
                        &fmt.Format as *const WAVEFORMATEX,
                        None,
                    )
                    .context("Process loopback IAudioClient::Initialize failed")?;
                None
            };
            let capture: IAudioCaptureClient = client.GetService()?;
            client
                .Start()
                .context("Process loopback IAudioClient::Start failed")?;
            Ok(Self {
                device: AudioDeviceInfo {
                    id: format!("pid:{target_pid}"),
                    name: label.to_string(),
                },
                channels: channels as usize,
                mix_format: None,
                exclusion_state: LoopbackExclusionState::Active,
                client,
                capture,
                event,
                is_loopback: true,
                pending: Vec::with_capacity(CAPTURE_SR as usize * channels as usize / 4),
                last_packet: Instant::now(),
            })
        }
    }

    /// Open capture, optionally excluding Clip it!'s own process audio when capturing the
    /// default speaker loopback (so notification chimes and editor playback stay out of clips).
    pub fn open_with_options(name: &str, is_loopback: bool, exclude_self: bool) -> Result<Self> {
        let (dev, info) = open_device_by_name(!is_loopback, name)?;
        let mut fallback_exclusion_state = LoopbackExclusionState::Standard;
        unsafe {
            // Try Windows process-exclusion loopback when capturing the system default speaker.
            if is_loopback && exclude_self {
                let is_default = name.is_empty()
                    || default_device_info(false).is_ok_and(|def| def.id == info.id);
                if is_default {
                    if let Ok(client) = activate_process_loopback(std::process::id(), false) {
                        let channels: u16 = 2;
                        let fmt = make_float_format(CAPTURE_SR, channels);
                        let flags = AUDCLNT_STREAMFLAGS_LOOPBACK
                            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
                        let buffer_duration_100ns = 1_000_000i64;
                        let ev_guard = OwnedEvent::new()?;
                        let init_ev = client.Initialize(
                            AUDCLNT_SHAREMODE_SHARED,
                            flags | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                            buffer_duration_100ns,
                            0,
                            &fmt.Format as *const WAVEFORMATEX,
                            None,
                        );
                        if init_ev.is_ok() && client.SetEventHandle(ev_guard.raw()).is_ok() {
                            if let Ok(capture) = client.GetService::<IAudioCaptureClient>() {
                                if client.Start().is_ok() {
                                    log::info!(
                                        "[{}] process-exclusion active (Clip it! audio excluded)",
                                        info.name
                                    );
                                    return Ok(Self {
                                        device: info,
                                        channels: channels as usize,
                                        mix_format: None,
                                        exclusion_state: LoopbackExclusionState::Active,
                                        client,
                                        capture,
                                        event: Some(ev_guard),
                                        is_loopback,
                                        pending: Vec::with_capacity(
                                            CAPTURE_SR as usize * channels as usize / 4,
                                        ),
                                        last_packet: Instant::now(),
                                    });
                                }
                            }
                        }
                    }
                    fallback_exclusion_state = LoopbackExclusionState::Unavailable;
                    log::debug!(
                        "Process-exclusion loopback unavailable on [{}]; using standard device loopback",
                        info.name
                    );
                } else {
                    fallback_exclusion_state = LoopbackExclusionState::NotDefaultDevice;
                }
            }

            let mut client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
            let mix_ptr = client.GetMixFormat()?;
            let native_channels = (*mix_ptr).nChannels.clamp(1, 8);
            let native_sr = (*mix_ptr).nSamplesPerSec;
            CoTaskMemFree(Some(mix_ptr as *const _));

            let channels = if is_loopback {
                native_channels.min(2)
            } else {
                native_channels
            };
            let fmt = make_float_format(CAPTURE_SR, channels);

            let loopback_flag = if is_loopback {
                AUDCLNT_STREAMFLAGS_LOOPBACK
            } else {
                0
            };
            // Skip Windows' PCM autoconverter when the mic/device already runs natively at 48 kHz
            // so the audio passes through bit-clean without unnecessary resampling.
            let native_passthrough = native_sr == CAPTURE_SR && channels == native_channels;
            let convert_flags =
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            let preferred_flags = if native_passthrough {
                loopback_flag
            } else {
                convert_flags | loopback_flag
            };
            let fallback_flags = convert_flags | loopback_flag;

            let buffer_duration_100ns = 1_000_000i64; // 100 ms ring buffer in WASAPI
            let ev_guard = OwnedEvent::new()?;

            let mut init_ev = client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                preferred_flags | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                buffer_duration_100ns,
                0,
                &fmt.Format as *const WAVEFORMATEX,
                None,
            );
            if init_ev.is_err() && preferred_flags != fallback_flags {
                client = dev.Activate(CLSCTX_ALL, None)?;
                init_ev = client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    fallback_flags | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                    buffer_duration_100ns,
                    0,
                    &fmt.Format as *const WAVEFORMATEX,
                    None,
                );
            }

            let event = if init_ev.is_ok() && client.SetEventHandle(ev_guard.raw()).is_ok() {
                Some(ev_guard)
            } else {
                // Activate a fresh IAudioClient before retrying without EVENTCALLBACK
                drop(ev_guard);
                client = dev.Activate(CLSCTX_ALL, None)?;
                client
                    .Initialize(
                        AUDCLNT_SHAREMODE_SHARED,
                        fallback_flags,
                        buffer_duration_100ns,
                        0,
                        &fmt.Format as *const WAVEFORMATEX,
                        None,
                    )
                    .context("IAudioClient::Initialize failed")?;
                None
            };

            let capture: IAudioCaptureClient = client.GetService()?;
            client.Start().context("IAudioClient::Start failed")?;

            Ok(Self {
                device: info,
                channels: channels as usize,
                mix_format: Some((native_sr, native_channels)),
                exclusion_state: fallback_exclusion_state,
                client,
                capture,
                event,
                is_loopback,
                pending: Vec::with_capacity(CAPTURE_SR as usize * channels as usize / 4),
                last_packet: Instant::now(),
            })
        }
    }

    /// Read exactly `num_frames` interleaved f32 frames (`num_frames * self.channels` samples).
    /// Returns `Ok(None)` if `stop` was signaled before completing the chunk.
    pub fn read_frames(
        &mut self,
        num_frames: usize,
        stop: &AtomicBool,
    ) -> Result<Option<Vec<f32>>> {
        let needed_samples = num_frames * self.channels;
        let mut empty_wakeups = 0u32;
        while self.pending.len() < needed_samples {
            if stop.load(Ordering::Relaxed) {
                return Ok(None);
            }
            let got_any = self.drain_packets()?;
            if self.pending.len() >= needed_samples {
                break;
            }
            if got_any {
                empty_wakeups = 0;
            } else {
                if let Some(ev) = &self.event {
                    // Event-driven wait (40ms timeout keeps loopback silence clock moving cleanly)
                    let res = unsafe { WaitForSingleObject(ev.raw(), 40) };
                    if res != WAIT_OBJECT_0 {
                        empty_wakeups = 0;
                        // Timed out: on silent loopback devices ONLY, synthesize silence matching
                        // elapsed time. Never inject artificial zero-silence gaps into microphones
                        // (which causes micro-stutters/pops on USB or driver jitter).
                        let elapsed = self.last_packet.elapsed();
                        if self.is_loopback && elapsed >= Duration::from_millis(40) {
                            let synth_frames = ((elapsed.as_secs_f64() * CAPTURE_SR as f64).round()
                                as usize)
                                .min(num_frames);
                            if synth_frames > 0 {
                                self.pending
                                    .resize(self.pending.len() + synth_frames * self.channels, 0.0);
                            }
                            self.last_packet = Instant::now();
                        }
                    } else {
                        // Guard against drivers that repeatedly signal EVENTCALLBACK with 0 frames ready
                        empty_wakeups = empty_wakeups.saturating_add(1);
                        if empty_wakeups >= 2 {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                    }
                } else {
                    std::thread::sleep(Duration::from_millis(12));
                    let elapsed = self.last_packet.elapsed();
                    if self.is_loopback && elapsed >= Duration::from_millis(40) {
                        let synth_frames = ((elapsed.as_secs_f64() * CAPTURE_SR as f64).round()
                            as usize)
                            .min(num_frames);
                        if synth_frames > 0 {
                            self.pending
                                .resize(self.pending.len() + synth_frames * self.channels, 0.0);
                        }
                        self.last_packet = Instant::now();
                    }
                }
            }
        }

        let chunk: Vec<f32> = self.pending.drain(..needed_samples).collect();
        Ok(Some(chunk))
    }

    // read_frames can return several chunks from one device wakeup.
    pub fn chunk_end(&self, epoch: Instant) -> f64 {
        self.last_packet
            .saturating_duration_since(epoch)
            .as_secs_f64()
            - self.pending.len() as f64 / (self.channels as f64 * CAPTURE_SR as f64)
    }

    fn drain_packets(&mut self) -> Result<bool> {
        let mut got_any = false;
        unsafe {
            loop {
                let packet_frames = self.capture.GetNextPacketSize()?;
                if packet_frames == 0 {
                    break;
                }
                let mut data_ptr = std::ptr::null_mut();
                let mut frames_avail = 0u32;
                let mut flags = 0u32;
                self.capture
                    .GetBuffer(&mut data_ptr, &mut frames_avail, &mut flags, None, None)?;
                if frames_avail == 0 {
                    self.capture.ReleaseBuffer(0)?;
                    break;
                }
                let n_samples = frames_avail as usize * self.channels;
                if (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data_ptr.is_null() {
                    self.pending.resize(self.pending.len() + n_samples, 0.0);
                } else {
                    let slice = std::slice::from_raw_parts(data_ptr as *const f32, n_samples);
                    self.pending.extend_from_slice(slice);
                }
                self.capture.ReleaseBuffer(frames_avail)?;
                self.last_packet = Instant::now();
                got_any = true;
            }
        }
        Ok(got_any)
    }
}

impl Drop for WasapiCapture {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

/// Play mono float32 samples at `sample_rate` on the named speaker (or default speaker if empty).
pub fn play_mono_f32(device_name: &str, sample_rate: u32, mono: &[f32]) -> Result<()> {
    if mono.is_empty() {
        return Ok(());
    }
    let (dev, _info) =
        open_device_by_name(false, device_name).or_else(|_| open_device_by_name(false, ""))?;

    unsafe {
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let mix_ptr = client.GetMixFormat()?;
        let channels = (*mix_ptr).nChannels.clamp(1, 8);
        CoTaskMemFree(Some(mix_ptr as *const _));

        let fmt = make_float_format(sample_rate, channels);
        let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            flags,
            2_000_000, // 200 ms buffer
            0,
            &fmt.Format as *const WAVEFORMATEX,
            None,
        )?;
        let buf_frames = client.GetBufferSize()? as usize;
        let render: IAudioRenderClient = client.GetService()?;
        client.Start()?;

        let ch = channels as usize;
        let mut idx = 0usize;
        while idx < mono.len() {
            let padding = client.GetCurrentPadding()? as usize;
            let avail = buf_frames.saturating_sub(padding);
            if avail == 0 {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            let to_write = avail.min(mono.len() - idx);
            let ptr = render.GetBuffer(to_write as u32)? as *mut f32;
            for i in 0..to_write {
                let s = mono[idx + i];
                for c in 0..ch {
                    ptr.add(i * ch + c).write(s);
                }
            }
            render.ReleaseBuffer(to_write as u32, 0)?;
            idx += to_write;
        }

        // Wait for remaining queued audio to drain
        loop {
            let padding = client.GetCurrentPadding()?;
            if padding == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        let _ = client.Stop();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires active Windows Audio service"]
    fn process_loopback_probe_sessions_and_capture_smoke() {
        let _ = list_audio_session_apps();
        let _ = active_audio_pids();

        if !process_loopback_supported() {
            return;
        }
        let mut cap = WasapiCapture::open_process_loopback(std::process::id(), "self-test")
            .expect("WASAPI process loopback should open on Windows build >= 20348");
        assert_eq!(cap.channels, 2);
        let stop = AtomicBool::new(false);
        let frames = cap
            .read_frames(480, &stop)
            .expect("process loopback read_frames should succeed")
            .expect("chunk should complete without stop");
        assert_eq!(frames.len(), 480 * 2);
    }
}
