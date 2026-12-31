//! Baseline benchmark harness for Clip it! commit f658f4b (v2.24.3 -> v2.25 comparison).
//!
//! Uses only actual app code and synthetic/temp inputs. Never touches installed app,
//! user settings, clip history, hotkeys, or private media.
//!
//! Run with:
//!   cargo test --manifest-path "Clip it!/Cargo.toml" --test bench_v225_baseline -j 2 -- --ignored --nocapture --test-threads=1

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clip_it::core::clips::{VideoThumbnailCache, THUMB_DEFAULT_WIDTH, THUMB_WIDTH_TIERS};
use clip_it::core::config::MAX_LOOKBACK_SECS;
use clip_it::core::engine::ced_model_paths;
use clip_it::core::recorder::{AudioRecorder, SourceKey, BUFFER_MARGIN, CHANNELS, SR};
use clip_it::core::sherpa::AudioTagger;
use clip_it::core::video_recorder::extract_video_thumbnail;
use clip_it::core::voice::VoiceCommands;
use clip_it::core::winutil;

#[repr(C)]
#[derive(Default)]
struct ProcessMemoryCountersEx {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_usage: usize,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> isize;
    fn K32GetProcessMemoryInfo(
        process: isize,
        ppsmem_counters: *mut ProcessMemoryCountersEx,
        cb: u32,
    ) -> i32;
}

#[derive(Debug, Clone, Copy)]
struct MemSnapshot {
    ws_bytes: usize,
    private_bytes: usize,
}

impl MemSnapshot {
    fn now() -> Self {
        let mut pmc = ProcessMemoryCountersEx {
            cb: std::mem::size_of::<ProcessMemoryCountersEx>() as u32,
            ..Default::default()
        };
        let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) };
        assert_ne!(ok, 0, "K32GetProcessMemoryInfo failed");
        Self {
            ws_bytes: pmc.working_set_size,
            private_bytes: pmc.private_usage,
        }
    }

    fn ws_mib(self) -> f64 {
        self.ws_bytes as f64 / (1024.0 * 1024.0)
    }

    fn priv_mib(self) -> f64 {
        self.private_bytes as f64 / (1024.0 * 1024.0)
    }

    fn delta_ws_mib(self, base: Self) -> f64 {
        (self.ws_bytes as isize - base.ws_bytes as isize) as f64 / (1024.0 * 1024.0)
    }

    fn delta_priv_mib(self, base: Self) -> f64 {
        (self.private_bytes as isize - base.private_bytes as isize) as f64 / (1024.0 * 1024.0)
    }
}

fn stats_ms(samples: &[f64]) -> (f64, f64, f64, f64) {
    assert!(!samples.is_empty());
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let min = sorted[0];
    let max = *sorted.last().unwrap();
    let mean = sorted.iter().sum::<f64>() / sorted.len() as f64;
    let mid = sorted.len() / 2;
    let median = if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        0.5 * (sorted[mid - 1] + sorted[mid])
    };
    (min, median, mean, max)
}

#[test]
#[ignore]
fn bench_1_game_only_idle_ai_memory() {
    println!(
        "\n=== BENCH 1: Model footprint only (simulated v2.24.3 idle, then explicit unload) ==="
    );

    winutil::trim_working_set();
    std::thread::sleep(Duration::from_millis(100));
    let m_base = MemSnapshot::now();
    println!(
        "Stage 0 [Process baseline, pre-AI]:      WS = {:7.2} MiB | Private = {:7.2} MiB",
        m_base.ws_mib(),
        m_base.priv_mib()
    );

    // 1. Load CED-Small audio classifier (same call as Engine::get_or_load_tagger)
    let (onnx, csv) = ced_model_paths().expect("bundled CED model paths");
    let t_ced = Instant::now();
    let tagger = AudioTagger::new_ced(&onnx, &csv, 1, 527).expect("load CED-Small");
    let ced_ms = t_ced.elapsed().as_secs_f64() * 1000.0;
    let m_ced = MemSnapshot::now();
    println!(
        "Stage 1 [+ CED-Small loaded ({:7.1} ms)]: WS = {:7.2} MiB ({:+.2}) | Private = {:7.2} MiB ({:+.2})",
        ced_ms,
        m_ced.ws_mib(),
        m_ced.delta_ws_mib(m_base),
        m_ced.priv_mib(),
        m_ced.delta_priv_mib(m_base)
    );

    // 2. Load VoxNexus Streaming ASR (same call as Controller::sync_voice_model while in-game)
    let (voice_tx, _voice_rx) = crossbeam_channel::unbounded();
    let voice: Arc<VoiceCommands> = VoiceCommands::new(voice_tx);
    let t_asr = Instant::now();
    voice.load();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !voice.is_ready() {
        assert!(
            Instant::now() < deadline,
            "VoxNexus ASR did not become ready"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let asr_ms = t_asr.elapsed().as_secs_f64() * 1000.0;
    let m_in_game = MemSnapshot::now();
    println!(
        "Stage 2 [+ VoxNexus ASR     ({:7.1} ms)]: WS = {:7.2} MiB ({:+.2}) | Private = {:7.2} MiB ({:+.2})",
        asr_ms,
        m_in_game.ws_mib(),
        m_in_game.delta_ws_mib(m_base),
        m_in_game.priv_mib(),
        m_in_game.delta_priv_mib(m_base)
    );

    // 3a. Simulate leaving game in baseline f658f4b while already running in tray:
    //     Controller::end_capture_session() calls engine.set_gated(true) + voice.stop()
    //     and Controller::sync_voice_model() leaves voice loaded when s.running == true,
    //     and engine.set_gated(true) does NOT call engine.unload_tagger() or trim_working_set().
    voice.stop();
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        voice.is_ready(),
        "baseline f658f4b leaves voice model loaded after voice.stop()"
    );
    let m_idle_untrimmed = MemSnapshot::now();
    println!(
        "Stage 3a [Game Only idle, untrimmed]:    WS = {:7.2} MiB ({:+.2}) | Private = {:7.2} MiB ({:+.2})",
        m_idle_untrimmed.ws_mib(),
        m_idle_untrimmed.delta_ws_mib(m_base),
        m_idle_untrimmed.priv_mib(),
        m_idle_untrimmed.delta_priv_mib(m_base)
    );

    // 3b. Same idle state after an explicit trim_working_set() (e.g. if window was closed to tray)
    winutil::trim_working_set();
    std::thread::sleep(Duration::from_millis(100));
    let m_idle_trimmed = MemSnapshot::now();
    println!(
        "Stage 3b [Game Only idle, after trim]:   WS = {:7.2} MiB ({:+.2}) | Private = {:7.2} MiB ({:+.2})",
        m_idle_trimmed.ws_mib(),
        m_idle_trimmed.delta_ws_mib(m_base),
        m_idle_trimmed.priv_mib(),
        m_idle_trimmed.delta_priv_mib(m_base)
    );

    // 4. Measure recoverable RAM if both models are unloaded on Game Only idle
    drop(tagger);
    voice.unload();
    // voice.unload() drops the recognizer and calls trim_working_set()
    winutil::trim_working_set();
    std::thread::sleep(Duration::from_millis(250));
    assert!(!voice.is_ready(), "voice model should be unloaded");
    let m_unloaded = MemSnapshot::now();
    println!(
        "Stage 4  [After unloading CED + ASR]:    WS = {:7.2} MiB ({:+.2}) | Private = {:7.2} MiB ({:+.2})",
        m_unloaded.ws_mib(),
        m_unloaded.delta_ws_mib(m_base),
        m_unloaded.priv_mib(),
        m_unloaded.delta_priv_mib(m_base)
    );
    println!(
        "Recoverable (3a untrimmed -> 4):         WS = {:+.2} MiB | Private = {:+.2} MiB",
        m_unloaded.delta_ws_mib(m_idle_untrimmed),
        m_unloaded.delta_priv_mib(m_idle_untrimmed)
    );
    println!(
        "Recoverable (3b trimmed   -> 4):         WS = {:+.2} MiB | Private = {:+.2} MiB",
        m_unloaded.delta_ws_mib(m_idle_trimmed),
        m_unloaded.delta_priv_mib(m_idle_trimmed)
    );
}

#[test]
#[ignore]
fn bench_2_360s_mono_mic_buffer_and_mix() {
    println!("\n=== BENCH 2: 360s Mono Mic Buffer Bytes & Mix (current checkout) ===");
    assert_eq!(MAX_LOOKBACK_SECS, 360);
    assert_eq!(SR, 48_000);
    assert_eq!(CHANNELS, 2);

    // Calculated baseline vs theoretical mono storage
    let exact_360_frames: usize = SR as usize * 360;
    let margin_363_frames: usize = SR as usize * (360 + BUFFER_MARGIN as usize);
    let calc_stereo_360_bytes = exact_360_frames * CHANNELS * std::mem::size_of::<i16>();
    let calc_stereo_363_bytes = margin_363_frames * CHANNELS * std::mem::size_of::<i16>();
    let calc_mono_360_bytes = exact_360_frames * 1 * std::mem::size_of::<i16>();
    let calc_mono_363_bytes = margin_363_frames * 1 * std::mem::size_of::<i16>();

    println!("Calculated PCM payload bytes (48 kHz i16):");
    println!(
        "  360s exact  -> baseline stereo (2 ch): {:10} bytes ({:.3} MiB) | mono (1 ch): {:10} bytes ({:.3} MiB)",
        calc_stereo_360_bytes,
        calc_stereo_360_bytes as f64 / (1024.0 * 1024.0),
        calc_mono_360_bytes,
        calc_mono_360_bytes as f64 / (1024.0 * 1024.0)
    );
    println!(
        "  363s (+3s)  -> baseline stereo (2 ch): {:10} bytes ({:.3} MiB) | mono (1 ch): {:10} bytes ({:.3} MiB)",
        calc_stereo_363_bytes,
        calc_stereo_363_bytes as f64 / (1024.0 * 1024.0),
        calc_mono_363_bytes,
        calc_mono_363_bytes as f64 / (1024.0 * 1024.0)
    );

    // Synthetic 50ms mono mic chunk (2400 frames, 1 channel)
    let chunk_frames = (SR as usize) / 20; // 2400 frames = 0.05s
    let mono_chunk: Vec<f32> = (0..chunk_frames)
        .map(|i| ((i as f32 * 440.0 * std::f32::consts::TAU / SR as f32).sin()) * 0.25)
        .collect();
    let mic_key = SourceKey::mic("Synthetic Mono Mic");

    // Part A: Exact 360.0s mono mic buffer (override_max = Some(360.0))
    winutil::trim_working_set();
    std::thread::sleep(Duration::from_millis(50));
    let m0 = MemSnapshot::now();
    let rec = AudioRecorder::new(Some(360.0));
    let chunks_360 = 360 * 20; // 7200 chunks
    let t_feed = Instant::now();
    for i in 1..=chunks_360 {
        let ts = i as f64 * 0.05;
        rec.feed(&mic_key, &mono_chunk, 1, 360.0, Some(ts));
    }
    let feed_ms = t_feed.elapsed().as_secs_f64() * 1000.0;
    let m1 = MemSnapshot::now();
    let end_ts = chunks_360 as f64 * 0.05;
    let buffered_s = rec.buffered_seconds(Some(end_ts));
    println!("\nMeasured 360s exact 1-ch mono mic feed (7,200 x 50ms chunks):");
    println!(
        "  buffered_seconds = {:.2} s | feed_time = {:.2} ms | WS delta = {:+.2} MiB | Private delta = {:+.2} MiB",
        buffered_s,
        feed_ms,
        m1.delta_ws_mib(m0),
        m1.delta_priv_mib(m0)
    );

    // Mix 360s mono-mic-only (5 runs)
    let mut mix_1src_ms = Vec::new();
    let mut out_samples = 0usize;
    let mut out_dur = 0.0f64;
    for _ in 0..5 {
        let t = Instant::now();
        let (pcm, dur) = rec
            .mix_window_for(end_ts - 360.0, end_ts, true)
            .expect("360s mix");
        mix_1src_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        out_samples = pcm.len();
        out_dur = dur;
        drop(pcm);
    }
    let (min, med, mean, max) = stats_ms(&mix_1src_ms);
    println!(
        "  mix(360.0) [1-src mono mic, 5 runs]: min={:.2} ms | med={:.2} ms | mean={:.2} ms | max={:.2} ms | out={} samples ({:.3} MiB stereo i16, {:.2} s)",
        min,
        med,
        mean,
        max,
        out_samples,
        (out_samples * 2) as f64 / (1024.0 * 1024.0),
        out_dur
    );

    // Part B: 2-source 360s mix (1-ch mono mic + 2-ch stereo output)
    let out_key = SourceKey::out("Synthetic Stereo Output");
    let stereo_chunk: Vec<f32> = (0..chunk_frames * 2)
        .map(|i| ((i as f32 * 220.0 * std::f32::consts::TAU / SR as f32).sin()) * 0.20)
        .collect();
    for i in 1..=chunks_360 {
        let ts = i as f64 * 0.05;
        rec.feed(&out_key, &stereo_chunk, 2, 360.0, Some(ts));
    }
    let m2 = MemSnapshot::now();
    let mut mix_2src_ms = Vec::new();
    for _ in 0..5 {
        let t = Instant::now();
        let (pcm, _dur) = rec
            .mix_window_for(end_ts - 360.0, end_ts, true)
            .expect("360s 2-src mix");
        mix_2src_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        drop(pcm);
    }
    let (min2, med2, mean2, max2) = stats_ms(&mix_2src_ms);
    println!(
        "  mix(360.0) [2-src mic+out, 5 runs]:  min={:.2} ms | med={:.2} ms | mean={:.2} ms | max={:.2} ms | total 2-src WS delta={:+.2} MiB | Private delta={:+.2} MiB",
        min2,
        med2,
        mean2,
        max2,
        m2.delta_ws_mib(m0),
        m2.delta_priv_mib(m0)
    );
    drop(rec);

    // Part C: Default AudioRecorder::new(None) with clip_length_secs = 360.0 (retains 363s due to BUFFER_MARGIN)
    winutil::trim_working_set();
    std::thread::sleep(Duration::from_millis(50));
    let m3 = MemSnapshot::now();
    let rec_default = AudioRecorder::new(None);
    let chunks_370 = 370 * 20; // feed 370s so ring trims to keep_seconds(360) = 363s
    for i in 1..=chunks_370 {
        let ts = i as f64 * 0.05;
        rec_default.feed(&mic_key, &mono_chunk, 1, 360.0, Some(ts));
    }
    let m4 = MemSnapshot::now();
    let end_370 = chunks_370 as f64 * 0.05;
    println!(
        "  default AudioRecorder(None) @360s:   buffered_seconds = {:.2} s | WS delta = {:+.2} MiB | Private delta = {:+.2} MiB",
        rec_default.buffered_seconds(Some(end_370)),
        m4.delta_ws_mib(m3),
        m4.delta_priv_mib(m3)
    );
}

fn find_bundled_ffmpeg() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let p = manifest_dir
        .join("native")
        .join("ffmpeg")
        .join("ffmpeg.exe");
    assert!(p.is_file(), "bundled ffmpeg not found at {}", p.display());
    p
}

fn generate_synthetic_mp4s(dir: &Path, count: usize) -> Vec<PathBuf> {
    let ffmpeg = find_bundled_ffmpeg();
    let mut paths = Vec::with_capacity(count);
    for idx in 0..count {
        let out = dir.join(format!("synthetic_clip_{:02}.mp4", idx + 1));
        // 2-second 1080p30 H.264 clip with the same test pattern per clip
        let status = Command::new(&ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1920x1080:rate=30:duration=2",
                "-c:v",
                "libx264",
                "-threads",
                "2",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+faststart",
            ])
            .arg(&out)
            .status()
            .expect("spawn bundled ffmpeg");
        assert!(
            status.success(),
            "ffmpeg failed generating {}",
            out.display()
        );
        paths.push(out);
    }
    paths
}

fn wait_all_thumbs(cache: &VideoThumbnailCache, paths: &[String], width: usize) -> Duration {
    let start = Instant::now();
    let deadline = start + Duration::from_secs(30);
    loop {
        let mut ready = 0usize;
        for p in paths {
            if cache.get_or_load_sized(p, width).is_some() {
                ready += 1;
            }
        }
        if ready == paths.len() {
            return start.elapsed();
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for thumbnails ({ready}/{})",
            paths.len()
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
#[ignore]
fn bench_3_thumbnail_cold_and_reopened() {
    println!("\n=== BENCH 3: Thumbnail Cold & Reopened Timings (current checkout) ===");
    let tmp = tempfile::tempdir().expect("tempdir");
    let clip_count = 8usize;
    let t_gen = Instant::now();
    let clip_paths = generate_synthetic_mp4s(tmp.path(), clip_count);
    println!(
        "Generated {} synthetic 1080p30 2s H.264 MP4s in {:.1} ms (temp dir, zero private media)",
        clip_count,
        t_gen.elapsed().as_secs_f64() * 1000.0
    );
    let path_strs: Vec<String> = clip_paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();

    // 1. Direct extract_video_thumbnail timings at Library tier (480px) and Default/Home tier (960px)
    let lib_tier = THUMB_WIDTH_TIERS[0]; // 480
    let home_tier = THUMB_DEFAULT_WIDTH; // 960

    let mut direct_480_ms = Vec::with_capacity(clip_count);
    let mut dim_480 = (0usize, 0usize);
    for p in &clip_paths {
        let t = Instant::now();
        let thumb = extract_video_thumbnail(p, lib_tier).expect("extract 480px thumb");
        direct_480_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        dim_480 = (thumb.width, thumb.height);
    }
    let (min480, med480, mean480, max480) = stats_ms(&direct_480_ms);
    println!(
        "Direct extract_video_thumbnail ({}px -> {}x{}, {} clips): min={:.2} ms | med={:.2} ms | mean={:.2} ms | max={:.2} ms",
        lib_tier, dim_480.0, dim_480.1, clip_count, min480, med480, mean480, max480
    );

    let mut direct_960_ms = Vec::with_capacity(clip_count);
    let mut dim_960 = (0usize, 0usize);
    for p in &clip_paths {
        let t = Instant::now();
        let thumb = extract_video_thumbnail(p, home_tier).expect("extract 960px thumb");
        direct_960_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        dim_960 = (thumb.width, thumb.height);
    }
    let (min960, med960, mean960, max960) = stats_ms(&direct_960_ms);
    println!(
        "Direct extract_video_thumbnail ({}px -> {}x{}, {} clips): min={:.2} ms | med={:.2} ms | mean={:.2} ms | max={:.2} ms",
        home_tier, dim_960.0, dim_960.1, clip_count, min960, med960, mean960, max960
    );

    // 2. Cold VideoThumbnailCache::default() batch load (8 clips @ 480px)
    let cache = VideoThumbnailCache::default();
    let cold_dur = wait_all_thumbs(&cache, &path_strs, lib_tier);
    let cold_ms = cold_dur.as_secs_f64() * 1000.0;
    println!(
        "VideoThumbnailCache COLD ({} clips @ {}px):            total={:.2} ms ({:.2} ms/clip)",
        clip_count,
        lib_tier,
        cold_ms,
        cold_ms / clip_count as f64
    );

    // 3. Warm in-session cache hit (while window stays open)
    let t_warm = Instant::now();
    for p in &path_strs {
        assert!(cache.get_or_load_sized(p, lib_tier).is_some());
    }
    let warm_us = t_warm.elapsed().as_secs_f64() * 1_000_000.0;
    println!(
        "VideoThumbnailCache WARM in-session ({} clips @ {}px): total={:.1} us ({:.1} us/clip)",
        clip_count,
        lib_tier,
        warm_us,
        warm_us / clip_count as f64
    );

    // 4. Reopened after hide-to-tray (baseline f658f4b calls thumb_cache.clear() in app_ui.rs:1994)
    cache.clear();
    let reopen_tray_dur = wait_all_thumbs(&cache, &path_strs, lib_tier);
    let reopen_tray_ms = reopen_tray_dur.as_secs_f64() * 1000.0;
    println!(
        "VideoThumbnailCache REOPENED after clear() ({} @ {}px): total={:.2} ms ({:.2} ms/clip)",
        clip_count,
        lib_tier,
        reopen_tray_ms,
        reopen_tray_ms / clip_count as f64
    );

    // 5. Reopened in a fresh VideoThumbnailCache instance (simulating app restart, no disk cache in f658f4b)
    let cache2 = VideoThumbnailCache::default();
    let reopen_fresh_dur = wait_all_thumbs(&cache2, &path_strs, lib_tier);
    let reopen_fresh_ms = reopen_fresh_dur.as_secs_f64() * 1000.0;
    println!(
        "VideoThumbnailCache REOPENED fresh instance ({} @ {}px): total={:.2} ms ({:.2} ms/clip)",
        clip_count,
        lib_tier,
        reopen_fresh_ms,
        reopen_fresh_ms / clip_count as f64
    );
    for path in path_strs {
        cache2.invalidate(&path);
    }
}
