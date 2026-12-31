//! Built-in chimes and short, locally imported notification sounds.

use std::collections::HashMap;
use std::f64::consts::PI;

use once_cell::sync::Lazy;
use parking_lot::Mutex;
use windows::core::PCWSTR;
use windows::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT};

use super::wasapi;

pub const SR: u32 = 44_100;

pub const SOUND_CUES: &[(&str, &str)] = &[
    ("chime", "Soft chime"),
    ("pop", "Bubble pop"),
    ("marimba", "Marimba"),
    ("bell", "Bright bell"),
    ("sparkle", "Sparkle"),
    ("woodblock", "Wood tap"),
    ("ping", "Sonar ping"),
    ("retro", "Arcade coin"),
];

static SAMPLE_CACHE: Lazy<Mutex<HashMap<(String, u32), Vec<f32>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

fn note(
    n: usize,
    start: f64,
    freq: f64,
    decay: f64,
    partials: &[(f64, f64, f64)],
    attack: f64,
) -> Vec<f64> {
    let mut out = vec![0.0_f64; n];
    let sr = SR as f64;
    for (i, slot) in out.iter_mut().enumerate() {
        let t = i as f64 / sr - start;
        if t < 0.0 {
            continue;
        }
        let att = (t / attack).min(1.0);
        let env = att * att * (-t / decay).exp();
        let mut tone = 0.0;
        for &(m, a, k) in partials {
            tone += a * (2.0 * PI * freq * m * t).sin() * (-t * k).exp();
        }
        *slot = tone * env;
    }
    out
}

fn room(x: &[f64], wet: f64) -> Vec<f64> {
    let mut y = x.to_vec();
    let sr = SR as f64;
    for &(delay, gain) in &[
        (0.029, 0.55),
        (0.041, 0.45),
        (0.067, 0.32),
        (0.097, 0.22),
        (0.131, 0.14),
    ] {
        let d = (sr * delay) as usize;
        if d < x.len() {
            for i in d..x.len() {
                y[i] += x[i - d] * gain * wet;
            }
        }
    }
    y
}

fn render(name: &str) -> Vec<f64> {
    let sr = SR as f64;
    let mut x = match name {
        "pop" => {
            let n = (sr * 0.32) as usize;
            let mut raw = vec![0.0_f64; n];
            let mut phase = 0.0_f64;
            for (i, slot) in raw.iter_mut().enumerate() {
                let t = i as f64 / sr;
                let freq = 380.0 + 520.0 * (1.0 - (-t / 0.035).exp());
                phase += 2.0 * PI * freq / sr;
                let att = (t / 0.004).min(1.0);
                let env = att * att * (-t / 0.07).exp();
                *slot = (phase.sin() + 0.12 * (2.0 * phase).sin()) * env;
            }
            room(&raw, 0.15)
        }
        "marimba" => {
            let n = (sr * 0.9) as usize;
            let wood = [(1.0, 1.0, 0.0), (4.0, 0.18, 18.0), (10.0, 0.04, 40.0)];
            let a = note(n, 0.0, 523.25, 0.22, &wood, 0.003);
            let b = note(n, 0.09, 659.25, 0.22, &wood, 0.003);
            let c = note(n, 0.18, 783.99, 0.22, &wood, 0.003);
            let sum: Vec<f64> = (0..n).map(|i| a[i] + b[i] + c[i]).collect();
            room(&sum, 0.18)
        }
        "bell" => {
            let n = (sr * 0.55) as usize;
            let bright = [(1.0, 1.0, 0.0), (2.0, 0.28, 0.0), (3.0, 0.08, 0.0)];
            let a = note(n, 0.0, 1318.5, 0.13, &bright, 0.004);
            let b = note(n, 0.11, 1760.0, 0.13, &bright, 0.004);
            (0..n).map(|i| a[i] + b[i]).collect()
        }
        "sparkle" => {
            let n = (sr * 0.85) as usize;
            let glass = [
                (1.0, 1.0, 0.0),
                (2.0, 0.22, 4.0),
                (3.0, 0.10, 8.0),
                (4.0, 0.04, 14.0),
            ];
            let a = note(n, 0.0, 880.0, 0.18, &glass, 0.004);
            let b = note(n, 0.075, 1108.73, 0.20, &glass, 0.004);
            let c = note(n, 0.15, 1318.51, 0.28, &glass, 0.004);
            let sum: Vec<f64> = (0..n).map(|i| a[i] + b[i] + c[i]).collect();
            room(&sum, 0.22)
        }
        "woodblock" => {
            let n = (sr * 0.36) as usize;
            let block = [(1.0, 1.0, 0.0), (2.76, 0.35, 35.0), (5.4, 0.10, 60.0)];
            let a = note(n, 0.0, 680.0, 0.042, &block, 0.0015);
            let b = note(n, 0.085, 880.0, 0.048, &block, 0.0015);
            let sum: Vec<f64> = (0..n).map(|i| a[i] + b[i]).collect();
            room(&sum, 0.10)
        }
        "ping" => {
            let n = (sr * 0.75) as usize;
            let pure = [(1.0, 1.0, 0.0), (2.0, 0.14, 9.0), (3.0, 0.03, 16.0)];
            let a = note(n, 0.0, 1046.5, 0.24, &pure, 0.006);
            room(&a, 0.28)
        }
        "retro" => {
            let n = (sr * 0.48) as usize;
            let chip = [(1.0, 1.0, 0.0), (3.0, 0.26, 6.0), (5.0, 0.10, 12.0)];
            let a = note(n, 0.0, 987.77, 0.08, &chip, 0.002);
            let b = note(n, 0.075, 1318.51, 0.16, &chip, 0.002);
            (0..n).map(|i| a[i] + b[i]).collect()
        }
        _ => {
            let n = (sr * 1.1) as usize;
            let soft = [(1.0, 1.0, 0.0), (2.0, 0.06, 6.0), (3.0, 0.015, 12.0)];
            let a = note(n, 0.0, 659.25, 0.32, &soft, 0.012);
            let b = note(n, 0.13, 987.77, 0.36, &soft, 0.012);
            let sum: Vec<f64> = (0..n).map(|i| a[i] + 0.85 * b[i]).collect();
            room(&sum, 0.25)
        }
    };

    let fade = x.len().min((sr * 0.04) as usize);
    let start = x.len() - fade;
    for i in 0..fade {
        let t = 1.0 - (i as f64 / (fade.saturating_sub(1).max(1)) as f64);
        x[start + i] *= t;
    }
    let peak = x.iter().fold(0.0_f64, |acc, &v| acc.max(v.abs())).max(1e-9);
    for v in &mut x {
        *v /= peak;
    }
    x
}

const MAX_BYTES: u64 = 5 * 1024 * 1024;
const MAX_SECONDS: usize = 3;
const INVALID: &str = "Choose a readable WAV, MP3 or FLAC audio file.";
const TOO_LONG: &str = "That sound is longer than 3 seconds. Trim it and try again.";

fn custom_path() -> std::path::PathBuf {
    super::version::data_dir().join("notification.wav")
}

/// Decode from a bounded snapshot. Never pass an arbitrary file to the playback API.
fn decode_sound(path: &std::path::Path) -> Result<Vec<f32>, &'static str> {
    use std::io::{Cursor, ErrorKind, Read};
    use symphonia::core::{
        audio::SampleBuffer, errors::Error, formats::FormatOptions, io::MediaSourceStream,
        probe::Hint,
    };

    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).map_err(|_| INVALID)?;
    if !file.metadata().map_err(|_| INVALID)?.is_file() {
        return Err(INVALID);
    }
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| INVALID)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("Choose a sound smaller than 5 MB.");
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let audio = match ext.as_str() {
        "wav" => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE"),
        "flac" => bytes.starts_with(b"fLaC"),
        "mp3" => {
            bytes.starts_with(b"ID3")
                || (bytes.len() >= 2 && bytes[0] == 0xff && bytes[1] & 0xe0 == 0xe0)
        }
        _ => false,
    };
    if !audio {
        return Err(INVALID);
    }
    let stream = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(&ext);
    let opts = FormatOptions {
        enable_gapless: true,
        ..Default::default()
    };
    let mut format = symphonia::default::get_probe()
        .format(&hint, stream, &opts, &Default::default())
        .map_err(|_| INVALID)?
        .format;
    let track = format.default_track().ok_or(INVALID)?;
    let id = track.id;
    let params = &track.codec_params;
    let rate = params.sample_rate.ok_or(INVALID)? as usize;
    if !(8000..=192000).contains(&rate) {
        return Err("Use a sample rate from 8 to 192 kHz.");
    }
    let max = rate * MAX_SECONDS;
    if params.n_frames.is_some_and(|n| n > max as u64) {
        return Err(TOO_LONG);
    }
    let mut decoder = symphonia::default::get_codecs()
        .make(params, &Default::default())
        .map_err(|_| INVALID)?;
    let mut mono = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(Error::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => break,
            Err(_) => return Err(INVALID),
        };
        if packet.track_id() != id {
            return Err(INVALID);
        }
        let decoded = decoder.decode(&packet).map_err(|_| INVALID)?;
        let spec = *decoded.spec();
        let channels = spec.channels.count();
        if spec.rate as usize != rate || !(1..=2).contains(&channels) {
            return Err("Choose a mono or stereo sound.");
        }
        if mono.len() + decoded.frames() > max {
            return Err(TOO_LONG);
        }
        let mut buf = SampleBuffer::<f32>::new(decoded.frames() as u64, spec);
        buf.copy_interleaved_ref(decoded);
        for frame in buf.samples().chunks_exact(channels) {
            let sample = frame.iter().sum::<f32>() / channels as f32;
            if !sample.is_finite() {
                return Err(INVALID);
            }
            mono.push(sample.clamp(-1.0, 1.0));
        }
    }
    if mono.is_empty() || !mono.iter().any(|v| v.abs() > 0.00003) {
        return Err("This file has no audible sound. Try another clip.");
    }
    // Match the same mono sample rate as the built-in chimes.
    let count = mono.len() * SR as usize / rate;
    if count == 0 {
        return Err(INVALID);
    }
    Ok((0..count)
        .map(|i| {
            let pos = i as f64 * rate as f64 / SR as f64;
            let left = pos as usize;
            let right = (left + 1).min(mono.len() - 1);
            mono[left] + (mono[right] - mono[left]) * pos.fract() as f32
        })
        .collect())
}

pub fn import_sound(path: &std::path::Path) -> Result<String, &'static str> {
    let mono = decode_sound(path)?;
    let dest = custom_path();
    let tmp = dest.with_extension("wav.tmp");
    let result = std::fs::create_dir_all(super::version::data_dir())
        .and_then(|_| std::fs::write(&tmp, encode_wav(&mono)))
        .and_then(|_| super::winutil::replace_file_atomic(&tmp, &dest));
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
        return Err("Could not save this sound. Check the app data folder.");
    }
    Ok(path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned())
}

fn read_custom(path: &std::path::Path) -> Option<Vec<f32>> {
    let mut wav = hound::WavReader::open(path).ok()?;
    let spec = wav.spec();
    if spec.channels != 1
        || spec.sample_rate != SR
        || spec.bits_per_sample != 16
        || wav.duration() == 0
        || wav.duration() > SR * MAX_SECONDS as u32
    {
        return None;
    }
    wav.samples::<i16>()
        .map(|v| v.ok().map(|x| x as f32 / 32768.0))
        .collect()
}

pub fn samples(volume: u32, name: &str) -> Vec<f32> {
    let vol = volume.min(100);
    let gain = 0.6 * (vol as f64 / 100.0).powi(2);
    if name == "custom" {
        if let Some(mut mono) = read_custom(&custom_path()) {
            for sample in &mut mono {
                *sample *= gain as f32;
            }
            return mono;
        }
        log::warn!("Custom sound unavailable, using Soft chime");
    }
    let key_name = if SOUND_CUES.iter().any(|(k, _)| *k == name) {
        name.to_string()
    } else {
        "chime".to_string()
    };
    let key = (key_name.clone(), vol);
    if let Some(cached) = SAMPLE_CACHE.lock().get(&key) {
        return cached.clone();
    }
    let out: Vec<f32> = render(&key_name)
        .into_iter()
        .map(|v| (v * gain) as f32)
        .collect();
    SAMPLE_CACHE.lock().insert(key, out.clone());
    out
}

fn encode_wav(f: &[f32]) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::with_capacity(f.len() * 2 + 64));
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: SR,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    if let Ok(mut w) = hound::WavWriter::new(&mut cursor, spec) {
        for s in f {
            let _ = w.write_sample((s.clamp(-1.0, 1.0) * 32767.0) as i16);
        }
        let _ = w.finalize();
    }
    cursor.into_inner()
}

/// Play a chime asynchronously on `device` (or default output if empty), falling back to WinMM PlaySoundW.
pub fn play_chime(volume: u32, device: &str, name: &str) {
    if volume == 0 {
        return;
    }
    let dev = device.to_string();
    let cue = name.to_string();
    std::thread::Builder::new()
        .name("chime".to_string())
        .spawn(move || {
            let mono = samples(volume, &cue);
            if let Err(e) = wasapi::play_mono_f32(&dev, SR, &mono) {
                log::warn!(
                    "Couldn't play sound on {} ({}); falling back to PlaySoundW",
                    if dev.is_empty() {
                        "default output"
                    } else {
                        &dev
                    },
                    e
                );
                let wav = encode_wav(&mono);
                unsafe {
                    let _ = PlaySoundW(
                        PCWSTR(wav.as_ptr() as *const u16),
                        None,
                        SND_MEMORY | SND_NODEFAULT,
                    );
                }
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_cue_accepts_three_seconds_and_rejects_long_or_fake_audio() {
        let dir = tempfile::tempdir().unwrap();
        let audio = dir.path().join("test.wav");
        let samples = vec![0.25; 3 * SR as usize];
        std::fs::write(&audio, encode_wav(&samples)).unwrap();
        assert_eq!(decode_sound(&audio).unwrap().len(), samples.len());
        assert_eq!(read_custom(&audio).unwrap().len(), samples.len());
        std::fs::write(&audio, encode_wav(&vec![0.25; samples.len() + 1])).unwrap();
        assert_eq!(decode_sound(&audio).unwrap_err(), TOO_LONG);
        assert!(read_custom(&audio).is_none());
        std::fs::write(&audio, b"fake video file").unwrap();
        assert!(decode_sound(&audio).is_err());
        let video = dir.path().join("test.mp4");
        std::fs::write(&video, encode_wav(&samples)).unwrap();
        assert!(decode_sound(&video).is_err());
        std::fs::File::create(&audio)
            .unwrap()
            .set_len(MAX_BYTES + 1)
            .unwrap();
        assert!(decode_sound(&audio).is_err());
    }

    #[test]
    fn test_all_chimes_render() {
        assert_eq!(SOUND_CUES.len(), crate::core::config::CUE_NAMES.len());
        for &(key, _) in SOUND_CUES {
            assert!(crate::core::config::CUE_NAMES.contains(&key));
            let s = samples(50, key);
            assert!(!s.is_empty());
            let wav = encode_wav(&s);
            assert!(wav.starts_with(b"RIFF"));
        }
    }
}
