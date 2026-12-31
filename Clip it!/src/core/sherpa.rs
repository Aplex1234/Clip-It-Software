//! Safe Rust bindings to `sherpa-onnx-c-api.dll` (loaded dynamically at runtime).
//! Struct layouts match `native/sherpa-onnx/c-api.h` byte-for-byte.

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_float};
use std::path::{Path, PathBuf};
use std::ptr;

use anyhow::{anyhow, Context, Result};
use libloading::Library;
use once_cell::sync::OnceCell;

use super::version;

// ============================================================================
// Raw C ABI structs matching sherpa-onnx c-api.h
// ============================================================================

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOnlineTransducerModelConfig {
    encoder: *const c_char,
    decoder: *const c_char,
    joiner: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOnlineParaformerModelConfig {
    encoder: *const c_char,
    decoder: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOnlineZipformer2CtcModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOnlineNemoCtcModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOnlineToneCtcModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxKaldiModelConfig {
    model_dir: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOnlineModelConfig {
    transducer: SherpaOnnxOnlineTransducerModelConfig,
    paraformer: SherpaOnnxOnlineParaformerModelConfig,
    zipformer2_ctc: SherpaOnnxOnlineZipformer2CtcModelConfig,
    tokens: *const c_char,
    num_threads: i32,
    provider: *const c_char,
    debug: i32,
    model_type: *const c_char,
    modeling_unit: *const c_char,
    bpe_vocab: *const c_char,
    tokens_buf: *const c_char,
    tokens_buf_size: i32,
    nemo_ctc: SherpaOnnxOnlineNemoCtcModelConfig,
    t_one_ctc: SherpaOnnxOnlineToneCtcModelConfig,
    kaldi: SherpaOnnxKaldiModelConfig,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxFeatureConfig {
    sample_rate: i32,
    feature_dim: i32,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxKeywordSpotterConfig {
    feat_config: SherpaOnnxFeatureConfig,
    model_config: SherpaOnnxOnlineModelConfig,
    max_active_paths: i32,
    num_trailing_blanks: i32,
    keywords_score: c_float,
    keywords_threshold: c_float,
    keywords_file: *const c_char,
    keywords_buf: *const c_char,
    keywords_buf_size: i32,
}

#[repr(C)]
struct SherpaOnnxKeywordResult {
    keyword: *const c_char,
    tokens: *const c_char,
    tokens_arr: *const *const c_char,
    count: i32,
    timestamps: *mut c_float,
    start_time: c_float,
    json: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineZipformerAudioTaggingModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxAudioTaggingModelConfig {
    zipformer: SherpaOnnxOfflineZipformerAudioTaggingModelConfig,
    ced: *const c_char,
    num_threads: i32,
    debug: i32,
    provider: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxAudioTaggingConfig {
    model: SherpaOnnxAudioTaggingModelConfig,
    labels: *const c_char,
    top_k: i32,
}

#[repr(C)]
struct SherpaOnnxAudioEvent {
    name: *const c_char,
    index: i32,
    prob: c_float,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOnlineCtcFstDecoderConfig {
    graph: *const c_char,
    max_active: i32,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxHomophoneReplacerConfig {
    dict_dir: *const c_char,
    lexicon: *const c_char,
    rule_fsts: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOnlineRecognizerConfig {
    feat_config: SherpaOnnxFeatureConfig,
    model_config: SherpaOnnxOnlineModelConfig,
    decoding_method: *const c_char,
    max_active_paths: i32,
    enable_endpoint: i32,
    rule1_min_trailing_silence: c_float,
    rule2_min_trailing_silence: c_float,
    rule3_min_utterance_length: c_float,
    hotwords_file: *const c_char,
    hotwords_score: c_float,
    ctc_fst_decoder_config: SherpaOnnxOnlineCtcFstDecoderConfig,
    rule_fsts: *const c_char,
    rule_fars: *const c_char,
    blank_penalty: c_float,
    hotwords_buf: *const c_char,
    hotwords_buf_size: i32,
    hr: SherpaOnnxHomophoneReplacerConfig,
}

#[repr(C)]
struct SherpaOnnxOnlineRecognizerResult {
    text: *const c_char,
    tokens: *const c_char,
    tokens_arr: *const *const c_char,
    timestamps: *mut c_float,
    count: i32,
    json: *const c_char,
}

// Opaque C handles
enum SherpaOnnxAudioTagging {}
enum SherpaOnnxOfflineStream {}
enum SherpaOnnxKeywordSpotter {}
enum SherpaOnnxOnlineRecognizer {}
enum SherpaOnnxOnlineStream {}
enum SherpaOnnxOfflineRecognizer {}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineTransducerModelConfig {
    encoder: *const c_char,
    decoder: *const c_char,
    joiner: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineParaformerModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineNemoEncDecCtcModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineWhisperModelConfig {
    encoder: *const c_char,
    decoder: *const c_char,
    language: *const c_char,
    task: *const c_char,
    tail_paddings: i32,
    enable_token_timestamps: i32,
    enable_segment_timestamps: i32,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineCanaryModelConfig {
    encoder: *const c_char,
    decoder: *const c_char,
    src_lang: *const c_char,
    tgt_lang: *const c_char,
    use_pnc: i32,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineCohereTranscribeModelConfig {
    encoder: *const c_char,
    decoder: *const c_char,
    language: *const c_char,
    use_punct: i32,
    use_itn: i32,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineFireRedAsrModelConfig {
    encoder: *const c_char,
    decoder: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineFireRedAsrCtcModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineW2vBertCtcModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineMoonshineModelConfig {
    preprocessor: *const c_char,
    encoder: *const c_char,
    uncached_decoder: *const c_char,
    cached_decoder: *const c_char,
    merged_decoder: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineTdnnModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineLMConfig {
    model: *const c_char,
    scale: c_float,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineSenseVoiceModelConfig {
    model: *const c_char,
    language: *const c_char,
    use_itn: i32,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineDolphinModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineZipformerCtcModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineWenetCtcModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineOmnilingualAsrCtcModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineFunASRNanoModelConfig {
    encoder_adaptor: *const c_char,
    llm: *const c_char,
    embedding: *const c_char,
    tokenizer: *const c_char,
    system_prompt: *const c_char,
    user_prompt: *const c_char,
    max_new_tokens: i32,
    temperature: c_float,
    top_p: c_float,
    seed: i32,
    language: *const c_char,
    itn: i32,
    hotwords: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineQwen3ASRModelConfig {
    conv_frontend: *const c_char,
    encoder: *const c_char,
    decoder: *const c_char,
    tokenizer: *const c_char,
    max_total_len: i32,
    max_new_tokens: i32,
    temperature: c_float,
    top_p: c_float,
    seed: i32,
    hotwords: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineMedAsrCtcModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineCtcFstDecoderConfig {
    graph: *const c_char,
    max_active: i32,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineModelConfig {
    transducer: SherpaOnnxOfflineTransducerModelConfig,
    paraformer: SherpaOnnxOfflineParaformerModelConfig,
    nemo_ctc: SherpaOnnxOfflineNemoEncDecCtcModelConfig,
    whisper: SherpaOnnxOfflineWhisperModelConfig,
    tdnn: SherpaOnnxOfflineTdnnModelConfig,
    tokens: *const c_char,
    num_threads: i32,
    debug: i32,
    provider: *const c_char,
    model_type: *const c_char,
    modeling_unit: *const c_char,
    bpe_vocab: *const c_char,
    telespeech_ctc: *const c_char,
    sense_voice: SherpaOnnxOfflineSenseVoiceModelConfig,
    moonshine: SherpaOnnxOfflineMoonshineModelConfig,
    fire_red_asr: SherpaOnnxOfflineFireRedAsrModelConfig,
    dolphin: SherpaOnnxOfflineDolphinModelConfig,
    zipformer_ctc: SherpaOnnxOfflineZipformerCtcModelConfig,
    canary: SherpaOnnxOfflineCanaryModelConfig,
    wenet_ctc: SherpaOnnxOfflineWenetCtcModelConfig,
    omnilingual: SherpaOnnxOfflineOmnilingualAsrCtcModelConfig,
    medasr: SherpaOnnxOfflineMedAsrCtcModelConfig,
    funasr_nano: SherpaOnnxOfflineFunASRNanoModelConfig,
    fire_red_asr_ctc: SherpaOnnxOfflineFireRedAsrCtcModelConfig,
    qwen3_asr: SherpaOnnxOfflineQwen3ASRModelConfig,
    cohere_transcribe: SherpaOnnxOfflineCohereTranscribeModelConfig,
    w2v_bert_ctc: SherpaOnnxOfflineW2vBertCtcModelConfig,
    kaldi: SherpaOnnxKaldiModelConfig,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineRecognizerConfig {
    feat_config: SherpaOnnxFeatureConfig,
    model_config: SherpaOnnxOfflineModelConfig,
    lm_config: SherpaOnnxOfflineLMConfig,
    decoding_method: *const c_char,
    max_active_paths: i32,
    hotwords_file: *const c_char,
    hotwords_score: c_float,
    rule_fsts: *const c_char,
    rule_fars: *const c_char,
    blank_penalty: c_float,
    hr: SherpaOnnxHomophoneReplacerConfig,
    ctc_fst_decoder_config: SherpaOnnxOfflineCtcFstDecoderConfig,
}

// ============================================================================
// Dynamic library table
// ============================================================================

struct SherpaApi {
    _ort_lib: Option<Library>,
    _lib: Library,

    // Audio tagging
    create_audio_tagging:
        unsafe extern "C" fn(*const SherpaOnnxAudioTaggingConfig) -> *const SherpaOnnxAudioTagging,
    destroy_audio_tagging: unsafe extern "C" fn(*const SherpaOnnxAudioTagging),
    audio_tagging_create_stream:
        unsafe extern "C" fn(*const SherpaOnnxAudioTagging) -> *const SherpaOnnxOfflineStream,
    accept_waveform_offline:
        unsafe extern "C" fn(*const SherpaOnnxOfflineStream, i32, *const c_float, i32),
    destroy_offline_stream: unsafe extern "C" fn(*const SherpaOnnxOfflineStream),
    audio_tagging_compute: unsafe extern "C" fn(
        *const SherpaOnnxAudioTagging,
        *const SherpaOnnxOfflineStream,
        i32,
    ) -> *const *const SherpaOnnxAudioEvent,
    audio_tagging_free_results: unsafe extern "C" fn(*const *const SherpaOnnxAudioEvent),

    // Keyword spotting
    create_kws: unsafe extern "C" fn(
        *const SherpaOnnxKeywordSpotterConfig,
    ) -> *const SherpaOnnxKeywordSpotter,
    destroy_kws: unsafe extern "C" fn(*const SherpaOnnxKeywordSpotter),
    create_kws_stream_with_keywords: unsafe extern "C" fn(
        *const SherpaOnnxKeywordSpotter,
        *const c_char,
    ) -> *const SherpaOnnxOnlineStream,
    destroy_online_stream: unsafe extern "C" fn(*const SherpaOnnxOnlineStream),
    online_stream_accept_waveform:
        unsafe extern "C" fn(*const SherpaOnnxOnlineStream, i32, *const c_float, i32),
    is_kws_stream_ready:
        unsafe extern "C" fn(*const SherpaOnnxKeywordSpotter, *const SherpaOnnxOnlineStream) -> i32,
    decode_kws_stream:
        unsafe extern "C" fn(*const SherpaOnnxKeywordSpotter, *const SherpaOnnxOnlineStream),
    reset_kws_stream:
        unsafe extern "C" fn(*const SherpaOnnxKeywordSpotter, *const SherpaOnnxOnlineStream),
    get_kws_result: unsafe extern "C" fn(
        *const SherpaOnnxKeywordSpotter,
        *const SherpaOnnxOnlineStream,
    ) -> *const SherpaOnnxKeywordResult,
    destroy_kws_result: unsafe extern "C" fn(*const SherpaOnnxKeywordResult),

    // Online streaming ASR recognizer
    create_online_recognizer: unsafe extern "C" fn(
        *const SherpaOnnxOnlineRecognizerConfig,
    ) -> *const SherpaOnnxOnlineRecognizer,
    destroy_online_recognizer: unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizer),
    create_online_stream:
        unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizer) -> *const SherpaOnnxOnlineStream,
    create_online_stream_with_hotwords: unsafe extern "C" fn(
        *const SherpaOnnxOnlineRecognizer,
        *const c_char,
    ) -> *const SherpaOnnxOnlineStream,
    is_online_stream_ready: unsafe extern "C" fn(
        *const SherpaOnnxOnlineRecognizer,
        *const SherpaOnnxOnlineStream,
    ) -> i32,
    decode_online_stream:
        unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizer, *const SherpaOnnxOnlineStream),
    get_online_stream_result: unsafe extern "C" fn(
        *const SherpaOnnxOnlineRecognizer,
        *const SherpaOnnxOnlineStream,
    ) -> *const SherpaOnnxOnlineRecognizerResult,
    destroy_online_recognizer_result: unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizerResult),
    reset_online_stream:
        unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizer, *const SherpaOnnxOnlineStream),
    is_online_stream_endpoint: unsafe extern "C" fn(
        *const SherpaOnnxOnlineRecognizer,
        *const SherpaOnnxOnlineStream,
    ) -> i32,

    // Offline ASR recognizer (used for on-demand clip subtitles)
    create_offline_recognizer: unsafe extern "C" fn(
        *const SherpaOnnxOfflineRecognizerConfig,
    ) -> *const SherpaOnnxOfflineRecognizer,
    destroy_offline_recognizer: unsafe extern "C" fn(*const SherpaOnnxOfflineRecognizer),
    create_offline_stream:
        unsafe extern "C" fn(*const SherpaOnnxOfflineRecognizer) -> *const SherpaOnnxOfflineStream,
    decode_offline_stream:
        unsafe extern "C" fn(*const SherpaOnnxOfflineRecognizer, *const SherpaOnnxOfflineStream),
    decode_multiple_offline_streams: unsafe extern "C" fn(
        *const SherpaOnnxOfflineRecognizer,
        *const *const SherpaOnnxOfflineStream,
        i32,
    ),
    get_offline_stream_result_json:
        unsafe extern "C" fn(*const SherpaOnnxOfflineStream) -> *const c_char,
    destroy_offline_stream_result_json: unsafe extern "C" fn(*const c_char),
}

// Function pointers in the loaded DLL are process-global and thread-safe to share.
unsafe impl Send for SherpaApi {}
unsafe impl Sync for SherpaApi {}

static API: OnceCell<Result<SherpaApi, String>> = OnceCell::new();

fn candidate_dll_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            dirs.push(parent.to_path_buf());
        }
    }
    let base = version::base_dir();
    dirs.push(base.clone());
    dirs.push(base.join("native").join("sherpa-onnx"));
    dirs
}

fn load_api() -> Result<&'static SherpaApi> {
    let res = API.get_or_init(|| {
        let mut search_errors = Vec::new();
        for dir in candidate_dll_dirs() {
            let c_api_path = dir.join("sherpa-onnx-c-api.dll");
            if !c_api_path.is_file() {
                continue;
            }
            // Preload onnxruntime.dll from the same folder so Windows resolves the dependency
            let ort_path = dir.join("onnxruntime.dll");
            let ort_lib = if ort_path.is_file() {
                unsafe { Library::new(&ort_path).ok() }
            } else {
                None
            };
            match unsafe { Library::new(&c_api_path) } {
                Ok(lib) => match unsafe { bind_symbols(ort_lib, lib) } {
                    Ok(api) => {
                        log::info!("Loaded sherpa-onnx C API from {}", c_api_path.display());
                        return Ok(api);
                    }
                    Err(e) => search_errors.push(format!("{}: {}", c_api_path.display(), e)),
                },
                Err(e) => search_errors.push(format!("{}: {}", c_api_path.display(), e)),
            }
        }
        Err(format!(
            "Could not load sherpa-onnx-c-api.dll (tried {:?}): {:?}",
            candidate_dll_dirs(),
            search_errors
        ))
    });
    match res {
        Ok(api) => Ok(api),
        Err(msg) => Err(anyhow!("{}", msg)),
    }
}

unsafe fn bind_symbols(ort_lib: Option<Library>, lib: Library) -> Result<SherpaApi> {
    macro_rules! sym {
        ($name:literal, $ty:ty) => {{
            let s: libloading::Symbol<$ty> = lib
                .get($name)
                .with_context(|| format!("missing symbol {}", String::from_utf8_lossy($name)))?;
            *s
        }};
    }
    let create_audio_tagging = sym!(
        b"SherpaOnnxCreateAudioTagging\0",
        unsafe extern "C" fn(*const SherpaOnnxAudioTaggingConfig) -> *const SherpaOnnxAudioTagging
    );
    let destroy_audio_tagging = sym!(
        b"SherpaOnnxDestroyAudioTagging\0",
        unsafe extern "C" fn(*const SherpaOnnxAudioTagging)
    );
    let audio_tagging_create_stream = sym!(
        b"SherpaOnnxAudioTaggingCreateOfflineStream\0",
        unsafe extern "C" fn(*const SherpaOnnxAudioTagging) -> *const SherpaOnnxOfflineStream
    );
    let accept_waveform_offline = sym!(
        b"SherpaOnnxAcceptWaveformOffline\0",
        unsafe extern "C" fn(*const SherpaOnnxOfflineStream, i32, *const c_float, i32)
    );
    let destroy_offline_stream = sym!(
        b"SherpaOnnxDestroyOfflineStream\0",
        unsafe extern "C" fn(*const SherpaOnnxOfflineStream)
    );
    let audio_tagging_compute = sym!(
        b"SherpaOnnxAudioTaggingCompute\0",
        unsafe extern "C" fn(
            *const SherpaOnnxAudioTagging,
            *const SherpaOnnxOfflineStream,
            i32,
        ) -> *const *const SherpaOnnxAudioEvent
    );
    let audio_tagging_free_results = sym!(
        b"SherpaOnnxAudioTaggingFreeResults\0",
        unsafe extern "C" fn(*const *const SherpaOnnxAudioEvent)
    );

    let create_kws = sym!(
        b"SherpaOnnxCreateKeywordSpotter\0",
        unsafe extern "C" fn(
            *const SherpaOnnxKeywordSpotterConfig,
        ) -> *const SherpaOnnxKeywordSpotter
    );
    let destroy_kws = sym!(
        b"SherpaOnnxDestroyKeywordSpotter\0",
        unsafe extern "C" fn(*const SherpaOnnxKeywordSpotter)
    );
    let create_kws_stream_with_keywords = sym!(
        b"SherpaOnnxCreateKeywordStreamWithKeywords\0",
        unsafe extern "C" fn(
            *const SherpaOnnxKeywordSpotter,
            *const c_char,
        ) -> *const SherpaOnnxOnlineStream
    );
    let destroy_online_stream = sym!(
        b"SherpaOnnxDestroyOnlineStream\0",
        unsafe extern "C" fn(*const SherpaOnnxOnlineStream)
    );
    let online_stream_accept_waveform = sym!(
        b"SherpaOnnxOnlineStreamAcceptWaveform\0",
        unsafe extern "C" fn(*const SherpaOnnxOnlineStream, i32, *const c_float, i32)
    );
    let is_kws_stream_ready = sym!(
        b"SherpaOnnxIsKeywordStreamReady\0",
        unsafe extern "C" fn(*const SherpaOnnxKeywordSpotter, *const SherpaOnnxOnlineStream) -> i32
    );
    let decode_kws_stream = sym!(
        b"SherpaOnnxDecodeKeywordStream\0",
        unsafe extern "C" fn(*const SherpaOnnxKeywordSpotter, *const SherpaOnnxOnlineStream)
    );
    let reset_kws_stream = sym!(
        b"SherpaOnnxResetKeywordStream\0",
        unsafe extern "C" fn(*const SherpaOnnxKeywordSpotter, *const SherpaOnnxOnlineStream)
    );
    let get_kws_result = sym!(
        b"SherpaOnnxGetKeywordResult\0",
        unsafe extern "C" fn(
            *const SherpaOnnxKeywordSpotter,
            *const SherpaOnnxOnlineStream,
        ) -> *const SherpaOnnxKeywordResult
    );
    let destroy_kws_result = sym!(
        b"SherpaOnnxDestroyKeywordResult\0",
        unsafe extern "C" fn(*const SherpaOnnxKeywordResult)
    );

    let create_online_recognizer = sym!(
        b"SherpaOnnxCreateOnlineRecognizer\0",
        unsafe extern "C" fn(
            *const SherpaOnnxOnlineRecognizerConfig,
        ) -> *const SherpaOnnxOnlineRecognizer
    );
    let destroy_online_recognizer = sym!(
        b"SherpaOnnxDestroyOnlineRecognizer\0",
        unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizer)
    );
    let create_online_stream = sym!(
        b"SherpaOnnxCreateOnlineStream\0",
        unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizer) -> *const SherpaOnnxOnlineStream
    );
    let create_online_stream_with_hotwords = sym!(
        b"SherpaOnnxCreateOnlineStreamWithHotwords\0",
        unsafe extern "C" fn(
            *const SherpaOnnxOnlineRecognizer,
            *const c_char,
        ) -> *const SherpaOnnxOnlineStream
    );
    let is_online_stream_ready = sym!(
        b"SherpaOnnxIsOnlineStreamReady\0",
        unsafe extern "C" fn(
            *const SherpaOnnxOnlineRecognizer,
            *const SherpaOnnxOnlineStream,
        ) -> i32
    );
    let decode_online_stream = sym!(
        b"SherpaOnnxDecodeOnlineStream\0",
        unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizer, *const SherpaOnnxOnlineStream)
    );
    let get_online_stream_result = sym!(
        b"SherpaOnnxGetOnlineStreamResult\0",
        unsafe extern "C" fn(
            *const SherpaOnnxOnlineRecognizer,
            *const SherpaOnnxOnlineStream,
        ) -> *const SherpaOnnxOnlineRecognizerResult
    );
    let destroy_online_recognizer_result = sym!(
        b"SherpaOnnxDestroyOnlineRecognizerResult\0",
        unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizerResult)
    );
    let reset_online_stream = sym!(
        b"SherpaOnnxOnlineStreamReset\0",
        unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizer, *const SherpaOnnxOnlineStream)
    );
    let is_online_stream_endpoint = sym!(
        b"SherpaOnnxOnlineStreamIsEndpoint\0",
        unsafe extern "C" fn(
            *const SherpaOnnxOnlineRecognizer,
            *const SherpaOnnxOnlineStream,
        ) -> i32
    );

    let create_offline_recognizer = sym!(
        b"SherpaOnnxCreateOfflineRecognizer\0",
        unsafe extern "C" fn(
            *const SherpaOnnxOfflineRecognizerConfig,
        ) -> *const SherpaOnnxOfflineRecognizer
    );
    let destroy_offline_recognizer = sym!(
        b"SherpaOnnxDestroyOfflineRecognizer\0",
        unsafe extern "C" fn(*const SherpaOnnxOfflineRecognizer)
    );
    let create_offline_stream = sym!(
        b"SherpaOnnxCreateOfflineStream\0",
        unsafe extern "C" fn(*const SherpaOnnxOfflineRecognizer) -> *const SherpaOnnxOfflineStream
    );
    let decode_offline_stream = sym!(
        b"SherpaOnnxDecodeOfflineStream\0",
        unsafe extern "C" fn(*const SherpaOnnxOfflineRecognizer, *const SherpaOnnxOfflineStream)
    );
    let decode_multiple_offline_streams = sym!(
        b"SherpaOnnxDecodeMultipleOfflineStreams\0",
        unsafe extern "C" fn(
            *const SherpaOnnxOfflineRecognizer,
            *const *const SherpaOnnxOfflineStream,
            i32,
        )
    );
    let get_offline_stream_result_json = sym!(
        b"SherpaOnnxGetOfflineStreamResultAsJson\0",
        unsafe extern "C" fn(*const SherpaOnnxOfflineStream) -> *const c_char
    );
    let destroy_offline_stream_result_json = sym!(
        b"SherpaOnnxDestroyOfflineStreamResultJson\0",
        unsafe extern "C" fn(*const c_char)
    );

    Ok(SherpaApi {
        _ort_lib: ort_lib,
        _lib: lib,
        create_audio_tagging,
        destroy_audio_tagging,
        audio_tagging_create_stream,
        accept_waveform_offline,
        destroy_offline_stream,
        audio_tagging_compute,
        audio_tagging_free_results,
        create_kws,
        destroy_kws,
        create_kws_stream_with_keywords,
        destroy_online_stream,
        online_stream_accept_waveform,
        is_kws_stream_ready,
        decode_kws_stream,
        reset_kws_stream,
        get_kws_result,
        destroy_kws_result,
        create_online_recognizer,
        destroy_online_recognizer,
        create_online_stream,
        create_online_stream_with_hotwords,
        is_online_stream_ready,
        decode_online_stream,
        get_online_stream_result,
        destroy_online_recognizer_result,
        reset_online_stream,
        is_online_stream_endpoint,
        create_offline_recognizer,
        destroy_offline_recognizer,
        create_offline_stream,
        decode_offline_stream,
        decode_multiple_offline_streams,
        get_offline_stream_result_json,
        destroy_offline_stream_result_json,
    })
}

fn path_to_cstring(p: &Path) -> Result<CString> {
    let s = p.to_string_lossy();
    CString::new(s.as_bytes()).map_err(|_| anyhow!("Path contains NUL byte: {}", p.display()))
}

// ============================================================================
// Safe AudioTagger wrapper (CED-Small)
// ============================================================================

pub struct AudioEvent {
    pub name: String,
    pub prob: f32,
}

pub struct AudioTagger {
    api: &'static SherpaApi,
    ptr: *const SherpaOnnxAudioTagging,
}

unsafe impl Send for AudioTagger {}

impl AudioTagger {
    pub fn new_ced(
        onnx_path: &Path,
        labels_path: &Path,
        num_threads: i32,
        top_k: i32,
    ) -> Result<Self> {
        let api = load_api()?;
        let ced_c = path_to_cstring(onnx_path)?;
        let labels_c = path_to_cstring(labels_path)?;
        let provider_c = CString::new("cpu").unwrap();
        let empty_c = CString::new("").unwrap();

        let cfg = SherpaOnnxAudioTaggingConfig {
            model: SherpaOnnxAudioTaggingModelConfig {
                zipformer: SherpaOnnxOfflineZipformerAudioTaggingModelConfig {
                    model: empty_c.as_ptr(),
                },
                ced: ced_c.as_ptr(),
                num_threads,
                debug: 0,
                provider: provider_c.as_ptr(),
            },
            labels: labels_c.as_ptr(),
            top_k,
        };

        let ptr = unsafe { (api.create_audio_tagging)(&cfg) };
        if ptr.is_null() {
            return Err(anyhow!(
                "SherpaOnnxCreateAudioTagging returned NULL for {}",
                onnx_path.display()
            ));
        }
        Ok(Self { api, ptr })
    }

    pub fn compute(&self, sample_rate: i32, samples: &[f32], top_k: i32) -> Vec<AudioEvent> {
        if samples.is_empty() {
            return Vec::new();
        }
        unsafe {
            let stream = (self.api.audio_tagging_create_stream)(self.ptr);
            if stream.is_null() {
                return Vec::new();
            }
            (self.api.accept_waveform_offline)(
                stream,
                sample_rate,
                samples.as_ptr(),
                samples.len() as i32,
            );
            let results = (self.api.audio_tagging_compute)(self.ptr, stream, top_k);
            let mut out = Vec::new();
            if !results.is_null() {
                let mut i = 0;
                loop {
                    let ev_ptr = *results.add(i);
                    if ev_ptr.is_null() {
                        break;
                    }
                    let ev = &*ev_ptr;
                    let name = if ev.name.is_null() {
                        String::new()
                    } else {
                        CStr::from_ptr(ev.name).to_string_lossy().into_owned()
                    };
                    out.push(AudioEvent {
                        name,
                        prob: ev.prob,
                    });
                    i += 1;
                }
                (self.api.audio_tagging_free_results)(results);
            }
            (self.api.destroy_offline_stream)(stream);
            out
        }
    }
}

impl Drop for AudioTagger {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { (self.api.destroy_audio_tagging)(self.ptr) };
            self.ptr = ptr::null();
        }
    }
}

// ============================================================================
// Safe KeywordSpotter wrapper (Zipformer-KWS)
// ============================================================================

pub struct KeywordSpotter {
    api: &'static SherpaApi,
    ptr: *const SherpaOnnxKeywordSpotter,
}

unsafe impl Send for KeywordSpotter {}
unsafe impl Sync for KeywordSpotter {}

pub struct KeywordStream {
    api: &'static SherpaApi,
    ptr: *const SherpaOnnxOnlineStream,
}

unsafe impl Send for KeywordStream {}

impl KeywordSpotter {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        tokens: &Path,
        encoder: &Path,
        decoder: &Path,
        joiner: &Path,
        keywords_file: &Path,
        num_threads: i32,
        keywords_score: f32,
        keywords_threshold: f32,
    ) -> Result<Self> {
        let api = load_api()?;
        let tokens_c = path_to_cstring(tokens)?;
        let enc_c = path_to_cstring(encoder)?;
        let dec_c = path_to_cstring(decoder)?;
        let joi_c = path_to_cstring(joiner)?;
        let kw_file_c = path_to_cstring(keywords_file)?;
        let provider_c = CString::new("cpu").unwrap();
        let empty_c = CString::new("").unwrap();

        let cfg = SherpaOnnxKeywordSpotterConfig {
            feat_config: SherpaOnnxFeatureConfig {
                sample_rate: 16000,
                feature_dim: 80,
            },
            model_config: SherpaOnnxOnlineModelConfig {
                transducer: SherpaOnnxOnlineTransducerModelConfig {
                    encoder: enc_c.as_ptr(),
                    decoder: dec_c.as_ptr(),
                    joiner: joi_c.as_ptr(),
                },
                paraformer: SherpaOnnxOnlineParaformerModelConfig {
                    encoder: ptr::null(),
                    decoder: ptr::null(),
                },
                zipformer2_ctc: SherpaOnnxOnlineZipformer2CtcModelConfig { model: ptr::null() },
                tokens: tokens_c.as_ptr(),
                num_threads,
                provider: provider_c.as_ptr(),
                debug: 0,
                model_type: empty_c.as_ptr(),
                modeling_unit: empty_c.as_ptr(),
                bpe_vocab: empty_c.as_ptr(),
                tokens_buf: ptr::null(),
                tokens_buf_size: 0,
                nemo_ctc: SherpaOnnxOnlineNemoCtcModelConfig { model: ptr::null() },
                t_one_ctc: SherpaOnnxOnlineToneCtcModelConfig { model: ptr::null() },
                kaldi: SherpaOnnxKaldiModelConfig {
                    model_dir: ptr::null(),
                },
            },
            max_active_paths: 8,
            num_trailing_blanks: 1,
            keywords_score,
            keywords_threshold,
            keywords_file: kw_file_c.as_ptr(),
            keywords_buf: ptr::null(),
            keywords_buf_size: 0,
        };

        let ptr = unsafe { (api.create_kws)(&cfg) };
        if ptr.is_null() {
            return Err(anyhow!("SherpaOnnxCreateKeywordSpotter returned NULL"));
        }
        Ok(Self { api, ptr })
    }

    pub fn create_stream_with_keywords(&self, keywords: &str) -> Result<KeywordStream> {
        let kw_c = CString::new(keywords).map_err(|_| anyhow!("keywords contain NUL"))?;
        let ptr = unsafe { (self.api.create_kws_stream_with_keywords)(self.ptr, kw_c.as_ptr()) };
        if ptr.is_null() {
            return Err(anyhow!(
                "SherpaOnnxCreateKeywordStreamWithKeywords returned NULL"
            ));
        }
        Ok(KeywordStream { api: self.api, ptr })
    }

    pub fn is_ready(&self, stream: &KeywordStream) -> bool {
        unsafe { (self.api.is_kws_stream_ready)(self.ptr, stream.ptr) != 0 }
    }

    pub fn decode(&self, stream: &KeywordStream) {
        unsafe { (self.api.decode_kws_stream)(self.ptr, stream.ptr) }
    }

    pub fn reset(&self, stream: &KeywordStream) {
        unsafe { (self.api.reset_kws_stream)(self.ptr, stream.ptr) }
    }

    pub fn get_result(&self, stream: &KeywordStream) -> String {
        unsafe {
            let res = (self.api.get_kws_result)(self.ptr, stream.ptr);
            if res.is_null() {
                return String::new();
            }
            let kw = if (*res).keyword.is_null() {
                String::new()
            } else {
                CStr::from_ptr((*res).keyword)
                    .to_string_lossy()
                    .into_owned()
            };
            (self.api.destroy_kws_result)(res);
            kw
        }
    }
}

impl Drop for KeywordSpotter {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { (self.api.destroy_kws)(self.ptr) };
            self.ptr = ptr::null();
        }
    }
}

impl KeywordStream {
    pub fn accept_waveform(&self, sample_rate: i32, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        unsafe {
            (self.api.online_stream_accept_waveform)(
                self.ptr,
                sample_rate,
                samples.as_ptr(),
                samples.len() as i32,
            );
        }
    }
}

impl Drop for KeywordStream {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { (self.api.destroy_online_stream)(self.ptr) };
            self.ptr = ptr::null();
        }
    }
}

// ============================================================================
// Safe OnlineRecognizer wrapper (Streaming Zipformer ASR, VoxNexus)
// ============================================================================

pub struct OnlineRecognizer {
    api: &'static SherpaApi,
    ptr: *const SherpaOnnxOnlineRecognizer,
}

unsafe impl Send for OnlineRecognizer {}
unsafe impl Sync for OnlineRecognizer {}

pub struct OnlineStream {
    api: &'static SherpaApi,
    ptr: *const SherpaOnnxOnlineStream,
}

unsafe impl Send for OnlineStream {}

impl OnlineRecognizer {
    pub fn streaming_transducer(
        tokens: &Path,
        encoder: &Path,
        decoder: &Path,
        joiner: &Path,
        num_threads: i32,
        beam_search: bool,
    ) -> Result<Self> {
        Self::build(
            tokens,
            Some([encoder, decoder, joiner]),
            None,
            num_threads,
            beam_search,
        )
    }

    /// One-file streaming model whose output is already the answer for each step.
    pub fn small_ctc(tokens: &Path, model: &Path, num_threads: i32) -> Result<Self> {
        anyhow::ensure!(
            tokens.is_file() && model.is_file(),
            "missing {}",
            model.display()
        );
        Self::build(tokens, None, Some(model), num_threads, false)
    }

    fn build(
        tokens: &Path,
        transducer: Option<[&Path; 3]>,
        ctc: Option<&Path>,
        num_threads: i32,
        beam_search: bool,
    ) -> Result<Self> {
        let api = load_api()?;
        let tokens_c = path_to_cstring(tokens)?;
        let parts = transducer.map(|t| t.map(path_to_cstring));
        let [enc_c, dec_c, joi_c] = match parts {
            Some([e, d, j]) => [Some(e?), Some(d?), Some(j?)],
            None => [None, None, None],
        };
        let ctc_c = ctc.map(path_to_cstring).transpose()?;
        let or_null = |s: &Option<CString>| s.as_ref().map_or(ptr::null(), |s| s.as_ptr());
        let provider_c = CString::new("cpu").unwrap();
        let decoding_c = CString::new(if beam_search {
            "modified_beam_search"
        } else {
            "greedy_search"
        })
        .unwrap();
        let empty_c = CString::new("").unwrap();

        let cfg = SherpaOnnxOnlineRecognizerConfig {
            feat_config: SherpaOnnxFeatureConfig {
                sample_rate: 16000,
                feature_dim: 80,
            },
            model_config: SherpaOnnxOnlineModelConfig {
                transducer: SherpaOnnxOnlineTransducerModelConfig {
                    encoder: or_null(&enc_c),
                    decoder: or_null(&dec_c),
                    joiner: or_null(&joi_c),
                },
                paraformer: SherpaOnnxOnlineParaformerModelConfig {
                    encoder: ptr::null(),
                    decoder: ptr::null(),
                },
                zipformer2_ctc: SherpaOnnxOnlineZipformer2CtcModelConfig {
                    model: or_null(&ctc_c),
                },
                tokens: tokens_c.as_ptr(),
                num_threads,
                provider: provider_c.as_ptr(),
                debug: 0,
                model_type: empty_c.as_ptr(),
                modeling_unit: empty_c.as_ptr(),
                bpe_vocab: empty_c.as_ptr(),
                tokens_buf: ptr::null(),
                tokens_buf_size: 0,
                nemo_ctc: SherpaOnnxOnlineNemoCtcModelConfig { model: ptr::null() },
                t_one_ctc: SherpaOnnxOnlineToneCtcModelConfig { model: ptr::null() },
                kaldi: SherpaOnnxKaldiModelConfig {
                    model_dir: ptr::null(),
                },
            },
            decoding_method: decoding_c.as_ptr(),
            // Boosts only apply to candidates that survive pruning, so keep enough of them.
            max_active_paths: 8,
            enable_endpoint: 1,
            rule1_min_trailing_silence: 1.6,
            rule2_min_trailing_silence: 0.9,
            rule3_min_utterance_length: 15.0,
            hotwords_file: empty_c.as_ptr(),
            hotwords_score: 1.5,
            ctc_fst_decoder_config: SherpaOnnxOnlineCtcFstDecoderConfig {
                graph: empty_c.as_ptr(),
                max_active: 3000,
            },
            rule_fsts: empty_c.as_ptr(),
            rule_fars: empty_c.as_ptr(),
            blank_penalty: 0.0,
            hotwords_buf: ptr::null(),
            hotwords_buf_size: 0,
            hr: SherpaOnnxHomophoneReplacerConfig {
                dict_dir: empty_c.as_ptr(),
                lexicon: empty_c.as_ptr(),
                rule_fsts: empty_c.as_ptr(),
            },
        };

        let ptr = unsafe { (api.create_online_recognizer)(&cfg) };
        if ptr.is_null() {
            return Err(anyhow!("SherpaOnnxCreateOnlineRecognizer returned NULL"));
        }
        Ok(Self { api, ptr })
    }

    pub fn create_stream(&self) -> Result<OnlineStream> {
        let ptr = unsafe { (self.api.create_online_stream)(self.ptr) };
        if ptr.is_null() {
            return Err(anyhow!("SherpaOnnxCreateOnlineStream returned NULL"));
        }
        Ok(OnlineStream { api: self.api, ptr })
    }

    pub fn create_stream_with_hotwords(&self, hotwords: &str) -> Result<OnlineStream> {
        let hw_c = CString::new(hotwords).map_err(|_| anyhow!("hotwords contain NUL"))?;
        let ptr = unsafe { (self.api.create_online_stream_with_hotwords)(self.ptr, hw_c.as_ptr()) };
        if ptr.is_null() {
            return Err(anyhow!(
                "SherpaOnnxCreateOnlineStreamWithHotwords returned NULL"
            ));
        }
        Ok(OnlineStream { api: self.api, ptr })
    }

    pub fn is_ready(&self, stream: &OnlineStream) -> bool {
        unsafe { (self.api.is_online_stream_ready)(self.ptr, stream.ptr) != 0 }
    }

    pub fn decode(&self, stream: &OnlineStream) {
        unsafe { (self.api.decode_online_stream)(self.ptr, stream.ptr) }
    }

    pub fn reset(&self, stream: &OnlineStream) {
        unsafe { (self.api.reset_online_stream)(self.ptr, stream.ptr) }
    }

    pub fn is_endpoint(&self, stream: &OnlineStream) -> bool {
        unsafe { (self.api.is_online_stream_endpoint)(self.ptr, stream.ptr) != 0 }
    }

    pub fn get_result(&self, stream: &OnlineStream) -> String {
        unsafe {
            let res = (self.api.get_online_stream_result)(self.ptr, stream.ptr);
            if res.is_null() {
                return String::new();
            }
            let text = if (*res).text.is_null() {
                String::new()
            } else {
                CStr::from_ptr((*res).text).to_string_lossy().into_owned()
            };
            (self.api.destroy_online_recognizer_result)(res);
            text
        }
    }
}

impl Drop for OnlineRecognizer {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { (self.api.destroy_online_recognizer)(self.ptr) };
            self.ptr = ptr::null();
        }
    }
}

impl OnlineStream {
    pub fn accept_waveform(&self, sample_rate: i32, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        unsafe {
            (self.api.online_stream_accept_waveform)(
                self.ptr,
                sample_rate,
                samples.as_ptr(),
                samples.len() as i32,
            );
        }
    }
}

impl Drop for OnlineStream {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { (self.api.destroy_online_stream)(self.ptr) };
            self.ptr = ptr::null();
        }
    }
}

// ============================================================================
// Safe OfflineRecognizer wrapper (Parakeet TDT for on-demand clip subtitles)
// ============================================================================

#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct OfflineTranscription {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub tokens: Vec<String>,
    #[serde(default)]
    pub timestamps: Vec<f32>,
    #[serde(default)]
    pub durations: Vec<f32>,
}

pub struct OfflineRecognizer {
    api: &'static SherpaApi,
    ptr: *const SherpaOnnxOfflineRecognizer,
}

unsafe impl Send for OfflineRecognizer {}

impl OfflineRecognizer {
    pub fn new_nemo_transducer(
        tokens: &Path,
        encoder: &Path,
        decoder: &Path,
        joiner: &Path,
        num_threads: i32,
    ) -> Result<Self> {
        let api = load_api()?;
        let tokens_c = path_to_cstring(tokens)?;
        let enc_c = path_to_cstring(encoder)?;
        let dec_c = path_to_cstring(decoder)?;
        let joi_c = path_to_cstring(joiner)?;
        let provider_c = CString::new("cpu").unwrap();
        let model_type_c = CString::new("nemo_transducer").unwrap();
        let decoding_c = CString::new("greedy_search").unwrap();

        let mut cfg: SherpaOnnxOfflineRecognizerConfig = unsafe { std::mem::zeroed() };
        cfg.feat_config.sample_rate = 16_000;
        cfg.feat_config.feature_dim = 80;
        cfg.model_config.transducer.encoder = enc_c.as_ptr();
        cfg.model_config.transducer.decoder = dec_c.as_ptr();
        cfg.model_config.transducer.joiner = joi_c.as_ptr();
        cfg.model_config.tokens = tokens_c.as_ptr();
        cfg.model_config.num_threads = num_threads.max(1);
        cfg.model_config.debug = 0;
        cfg.model_config.provider = provider_c.as_ptr();
        cfg.model_config.model_type = model_type_c.as_ptr();
        cfg.decoding_method = decoding_c.as_ptr();

        let ptr = unsafe { (api.create_offline_recognizer)(&cfg) };
        if ptr.is_null() {
            return Err(anyhow!(
                "SherpaOnnxCreateOfflineRecognizer returned NULL for encoder {}",
                encoder.display()
            ));
        }
        Ok(Self { api, ptr })
    }

    pub fn transcribe(&self, sample_rate: i32, samples: &[f32]) -> Result<OfflineTranscription> {
        if samples.is_empty() {
            return Ok(OfflineTranscription::default());
        }
        let n_samples = i32::try_from(samples.len())
            .map_err(|_| anyhow!("audio slice too long for offline ASR"))?;
        let stream = unsafe { (self.api.create_offline_stream)(self.ptr) };
        if stream.is_null() {
            return Err(anyhow!("SherpaOnnxCreateOfflineStream returned NULL"));
        }
        let res = (|| {
            unsafe {
                (self.api.accept_waveform_offline)(
                    stream,
                    sample_rate,
                    samples.as_ptr(),
                    n_samples,
                );
                (self.api.decode_offline_stream)(self.ptr, stream);
            }
            self.read_stream_result(stream)
        })();
        unsafe { (self.api.destroy_offline_stream)(stream) };
        res
    }

    /// Decode multiple utterances in a single batched ONNX Runtime call.
    pub fn transcribe_batch(
        &self,
        sample_rate: i32,
        chunks: &[&[f32]],
    ) -> Result<Vec<OfflineTranscription>> {
        if chunks.is_empty() {
            return Ok(Vec::new());
        }
        if chunks.len() == 1 {
            return Ok(vec![self.transcribe(sample_rate, chunks[0])?]);
        }

        let mut streams: Vec<*const SherpaOnnxOfflineStream> = Vec::with_capacity(chunks.len());
        let mut active_indices: Vec<usize> = Vec::with_capacity(chunks.len());
        let mut results: Vec<OfflineTranscription> =
            vec![OfflineTranscription::default(); chunks.len()];

        let batch_res = (|| -> Result<()> {
            for (idx, &samples) in chunks.iter().enumerate() {
                if samples.is_empty() {
                    continue;
                }
                let n_samples = i32::try_from(samples.len())
                    .map_err(|_| anyhow!("audio slice too long for offline ASR"))?;
                let stream = unsafe { (self.api.create_offline_stream)(self.ptr) };
                if stream.is_null() {
                    return Err(anyhow!("SherpaOnnxCreateOfflineStream returned NULL"));
                }
                streams.push(stream);
                active_indices.push(idx);
                unsafe {
                    (self.api.accept_waveform_offline)(
                        stream,
                        sample_rate,
                        samples.as_ptr(),
                        n_samples,
                    );
                }
            }
            if !streams.is_empty() {
                unsafe {
                    (self.api.decode_multiple_offline_streams)(
                        self.ptr,
                        streams.as_ptr(),
                        streams.len() as i32,
                    );
                }
                for (stream, orig_idx) in streams.iter().zip(active_indices.iter()) {
                    results[*orig_idx] = self.read_stream_result(*stream)?;
                }
            }
            Ok(())
        })();

        for stream in streams {
            unsafe { (self.api.destroy_offline_stream)(stream) };
        }
        batch_res?;
        Ok(results)
    }

    fn read_stream_result(
        &self,
        stream: *const SherpaOnnxOfflineStream,
    ) -> Result<OfflineTranscription> {
        let json_ptr = unsafe { (self.api.get_offline_stream_result_json)(stream) };
        if json_ptr.is_null() {
            return Ok(OfflineTranscription::default());
        }
        let raw = unsafe { CStr::from_ptr(json_ptr) }
            .to_string_lossy()
            .into_owned();
        unsafe { (self.api.destroy_offline_stream_result_json)(json_ptr) };
        let parsed: OfflineTranscription =
            serde_json::from_str(&raw).context("parsing offline ASR result JSON")?;
        Ok(parsed)
    }
}

impl Drop for OfflineRecognizer {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { (self.api.destroy_offline_recognizer)(self.ptr) };
            self.ptr = ptr::null();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::engine::{ced_model_paths, classify_with_tagger};
    use crate::core::voice::{encode_keywords, load_token_set, model_files};

    fn read_wav_f32(path: &Path) -> (i32, Vec<f32>) {
        let mut r = hound::WavReader::open(path).unwrap();
        let spec = r.spec();
        let samples: Vec<f32> = r
            .samples::<i16>()
            .map(|s| s.unwrap() as f32 / 32768.0)
            .collect();
        (spec.sample_rate as i32, samples)
    }

    #[test]
    fn test_real_ced_mini_inference() {
        let (onnx, csv) = ced_model_paths().expect("CED model files present");
        let tagger = AudioTagger::new_ced(&onnx, &csv, 1, 527).expect("AudioTagger created");
        // Classify 1s of silence/low sine wave at 48 kHz
        let buf: Vec<f32> = (0..48_000)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin() * 0.1)
            .collect();
        let (scores, top) = classify_with_tagger(&tagger, &buf);
        assert!(scores.contains_key("laughter"));
        assert!(!top.is_empty(), "expected non-empty top AudioSet label");
    }

    #[test]
    fn test_real_zipformer_kws_on_test_wavs() {
        let (tokens, enc, dec, joi) = model_files(None).expect("KWS model files present");
        let token_set = load_token_set(&tokens);
        let kw_file = version::resource("models/kws/keywords.txt");
        let kws = KeywordSpotter::new(&tokens, &enc, &dec, &joi, &kw_file, 1, 1.0, 0.30)
            .expect("KeywordSpotter created");

        let phrases = vec![
            "clip that".to_string(),
            "don't clip".to_string(),
            "no way".to_string(),
            "let's go".to_string(),
        ];
        let kw_str = encode_keywords(&phrases, &token_set);

        for (wav_name, expected) in [
            ("clip_that.wav", "clip that"),
            ("dont_clip.wav", "don't clip"),
        ] {
            let wav_path = version::resource(&format!("tests/data/{}", wav_name));
            if !wav_path.is_file() {
                continue;
            }
            let (sr, samples) = read_wav_f32(&wav_path);
            let stream = kws.create_stream_with_keywords(&kw_str).unwrap();
            let mut detected = String::new();
            for chunk in samples.chunks(800) {
                stream.accept_waveform(sr, chunk);
                while kws.is_ready(&stream) {
                    kws.decode(&stream);
                }
                let res = kws.get_result(&stream);
                if !res.is_empty() {
                    detected = res.replace('_', " ").trim().to_lowercase();
                    kws.reset(&stream);
                    break;
                }
            }
            // Tail padding to flush final frames
            if detected.is_empty() {
                let pad = vec![0.0_f32; sr as usize * 2];
                stream.accept_waveform(sr, &pad);
                while kws.is_ready(&stream) {
                    kws.decode(&stream);
                }
                let res = kws.get_result(&stream);
                if !res.is_empty() {
                    detected = res.replace('_', " ").trim().to_lowercase();
                }
            }
            assert_eq!(
                detected, expected,
                "KWS failed to detect '{}' in {}",
                expected, wav_name
            );
        }
    }
}
