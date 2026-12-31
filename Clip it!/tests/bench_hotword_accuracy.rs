//! Before/After hotword boosting & recognition accuracy benchmark.
//! Evaluates the standard voice (VoxNexus) and Light (Zipformer-KWS)
//! across clean + realistic gaming-mic perturbations (quiet, noisy, fast, slow).
//!
//! Run with:
//!   cargo test --release --test bench_hotword_accuracy -j 2 -- --ignored --nocapture

use std::sync::Arc;
use std::time::{Duration, Instant};

use clip_it::core::config::Settings;
use clip_it::core::version;
use clip_it::core::voice::{VoiceCommands, VoiceKind, VoiceMode, VoiceSettings};

fn read_wav_48k(name: &str) -> Vec<f32> {
    let mut reader =
        hound::WavReader::open(version::resource(&format!("tests/data/{name}"))).unwrap();
    let spec = reader.spec();
    assert_eq!(spec.sample_rate, 16_000);
    let scale = (1_i64 << (spec.bits_per_sample - 1)) as f32;
    let samples: Vec<f32> = reader
        .samples::<i32>()
        .map(|s| s.unwrap() as f32 / scale)
        .collect();
    samples
        .chunks(spec.channels as usize)
        .flat_map(|c| [c.iter().sum::<f32>() / c.len() as f32; 3])
        .collect()
}

fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
    (sum / samples.len() as f64).sqrt() as f32
}

/// Deterministic LCG pseudo-random noise at a target SNR (dB) relative to speech RMS.
fn add_noise_snr(samples: &[f32], snr_db: f32, seed: u64) -> Vec<f32> {
    let sig_rms = rms(samples).max(1e-4);
    let noise_rms = sig_rms / 10.0_f32.powf(snr_db / 20.0);
    let mut state = seed;
    let mut next_f32 = || -> f32 {
        // Box-Muller-like sum of 3 uniform samples for roughly Gaussian noise
        let mut acc = 0.0_f32;
        for _ in 0..3 {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let u = ((state >> 33) as f32) / ((1u64 << 31) as f32) * 2.0 - 1.0;
            acc += u;
        }
        acc
    };
    let raw_noise: Vec<f32> = (0..samples.len()).map(|_| next_f32()).collect();
    let raw_rms = rms(&raw_noise).max(1e-6);
    let scale = noise_rms / raw_rms;
    samples
        .iter()
        .zip(raw_noise.iter())
        .map(|(&s, &n)| (s + n * scale).clamp(-1.0, 1.0))
        .collect()
}

/// Linear resampling for speed perturbation (rate > 1.0 = faster, < 1.0 = slower).
fn resample_speed(samples: &[f32], speed: f32) -> Vec<f32> {
    let out_len = ((samples.len() as f32) / speed).max(1.0) as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f32 * speed;
        let idx = pos.floor() as usize;
        let frac = pos - idx as f32;
        let a = samples[idx.min(samples.len() - 1)];
        let b = samples[(idx + 1).min(samples.len() - 1)];
        out.push(a + (b - a) * frac);
    }
    out
}

fn scale_gain(samples: &[f32], gain: f32) -> Vec<f32> {
    samples
        .iter()
        .map(|&s| (s * gain).clamp(-1.0, 1.0))
        .collect()
}

fn eval_mode(mode: VoiceMode) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let voice: Arc<VoiceCommands> = VoiceCommands::new(tx);
    voice.set_mode(mode);
    let t0 = Instant::now();
    voice.load();
    while !voice.is_ready() {
        assert!(
            voice.is_loading() || voice.is_ready(),
            "model failed to load"
        );
        assert!(t0.elapsed() < Duration::from_secs(60), "model did not load");
        std::thread::sleep(Duration::from_millis(5));
    }

    let mut settings = Settings::default();
    settings.hype_phrases = true;
    settings.voice_always_awake = true;
    settings.custom_clip_phrases = vec!["let's go".into(), "no way".into()];
    let cfg = VoiceSettings::from_settings(&settings);
    let zero = vec![0.0_f32; 2400];

    let fixtures: &[(&str, Option<(VoiceKind, &str)>)] = &[
        ("clip_that.wav", Some((VoiceKind::Clip, "clip that"))),
        ("lets_go.wav", Some((VoiceKind::Clip, "let's go"))),
        ("no_way.wav", Some((VoiceKind::Clip, "no way"))),
        ("dont_clip.wav", None),
        ("nice_shot.wav", None),
        ("lets_see.wav", None),
        ("no_wait_come_back.wav", None),
    ];

    let conditions: &[(&str, fn(&[f32]) -> Vec<f32>)] = &[
        ("clean", |s| s.to_vec()),
        ("quiet_0.2x", |s| scale_gain(s, 0.20)),
        ("snr_12db", |s| add_noise_snr(s, 12.0, 0x1234_5678)),
        ("snr_6db", |s| add_noise_snr(s, 6.0, 0x9ABC_DEF0)),
        ("snr_2db", |s| add_noise_snr(s, 2.0, 0xCAFE_BABE)),
        ("snr_0db", |s| add_noise_snr(s, 0.0, 0xDEAD_BEEF)),
        ("fast_1.15x", |s| resample_speed(s, 1.15)),
        ("slow_0.88x", |s| resample_speed(s, 0.88)),
    ];

    let mut tp = 0usize;
    let mut fn_cnt = 0usize;
    let mut tn = 0usize;
    let mut fp = 0usize;
    let mut total_chunks = 0usize;
    let mut total_feed_ms = 0.0f64;

    println!(
        "\n=== Accuracy Matrix: {mode:?} ({}) ===",
        voice.diagnostics().backend
    );
    for (cond_name, transform) in conditions {
        let mut c_tp = 0;
        let mut c_pos = 0;
        let mut c_fp = 0;
        let mut c_neg = 0;
        let mut misses = Vec::new();
        let mut false_pos = Vec::new();

        for (wav, expected) in fixtures {
            let audio = transform(&read_wav_48k(wav));
            voice.reset_stream_and_preroll();
            while rx.try_recv().is_ok() {}
            let mut feed = |buf: &[f32]| {
                let t = Instant::now();
                voice.feed_with_config(buf, false, &cfg);
                total_feed_ms += t.elapsed().as_secs_f64() * 1000.0;
                total_chunks += 1;
            };
            for _ in 0..20 {
                feed(&zero);
            }
            for chunk in audio.chunks(2400) {
                let mut buf = chunk.to_vec();
                buf.resize(2400, 0.0);
                feed(&buf);
            }
            for _ in 0..50 {
                feed(&zero);
            }
            let heard: Vec<(VoiceKind, String)> = rx.try_iter().map(|h| (h.kind, h.text)).collect();
            match expected {
                Some((ek, et)) => {
                    c_pos += 1;
                    let exact = heard.len() == 1 && heard[0].0 == *ek && heard[0].1 == *et;
                    if exact {
                        tp += 1;
                        c_tp += 1;
                    } else {
                        fn_cnt += 1;
                        misses.push(format!("{wav} (got {heard:?})"));
                    }
                }
                None => {
                    c_neg += 1;
                    if heard.is_empty() {
                        tn += 1;
                    } else {
                        fp += 1;
                        c_fp += 1;
                        false_pos.push(format!("{wav} (got {heard:?})"));
                    }
                }
            }
        }
        println!(
            "  {cond_name:<12} | Recall {c_tp}/{c_pos} | FP {c_fp}/{c_neg}{}{}",
            if misses.is_empty() {
                String::new()
            } else {
                format!(" | misses: {}", misses.join(", "))
            },
            if false_pos.is_empty() {
                String::new()
            } else {
                format!(" | FPs: {}", false_pos.join(", "))
            },
        );
    }
    let total = tp + fn_cnt + tn + fp;
    let acc = 100.0 * (tp + tn) as f64 / total as f64;
    let rec = 100.0 * tp as f64 / (tp + fn_cnt) as f64;
    let fpr = 100.0 * fp as f64 / (tn + fp) as f64;
    let mean_ms = total_feed_ms / total_chunks as f64;
    println!(
        "  TOTAL: Accuracy {}/{total} ({acc:.1}%) | Recall {tp}/{} ({rec:.1}%) | FP {fp}/{} ({fpr:.1}%) | mean chunk {mean_ms:.3} ms",
        tp + tn,
        tp + fn_cnt,
        tn + fp,
    );
    voice.unload();
}

#[test]
#[ignore]
fn bench_accuracy_full() {
    eval_mode(VoiceMode::Full);
}

#[test]
#[ignore]
fn bench_accuracy_light() {
    eval_mode(VoiceMode::Light);
}
