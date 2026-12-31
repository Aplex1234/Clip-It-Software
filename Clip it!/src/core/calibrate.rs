//! Five-minute call calibration. Keep classifier scores in memory, never audio.
use std::collections::HashMap;
use std::time::{Duration, Instant};

use super::config::{DetectionProfile, Settings};
use super::engine::{trigger_hops_for, HOP};

pub const CALL_TIME: Duration = Duration::from_secs(300);
const SLOTS: usize = (CALL_TIME.as_secs() as f64 / HOP) as usize;

pub struct CallSample {
    started: Instant,
    target: Option<String>,
    profile: DetectionProfile,
    sounds: Vec<String>,
    // Each source needs to satisfy the duration rule independently.
    scores: HashMap<String, HashMap<String, Vec<f32>>>,
}

pub struct Report {
    pub target: Option<String>,
    pub rows: Vec<SoundResult>,
    profile: DetectionProfile,
}

pub struct SoundResult {
    pub sound: String,
    pub observed: bool,
    pub moments: usize,
    pub current: f32,
    pub suggested: f32,
    pub remaining: usize,
}

impl CallSample {
    pub fn new(settings: &Settings, key: Option<&str>) -> Self {
        Self {
            started: Instant::now(),
            target: key.map(str::to_owned),
            profile: settings.profile(key).clone(),
            sounds: settings.triggers_for(key).cloned().collect(),
            scores: HashMap::new(),
        }
    }

    pub fn uses_source(&self, source: &str) -> bool {
        self.sounds
            .iter()
            .any(|sound| self.profile.listens_to(sound, source))
    }

    pub fn has_scores(&self) -> bool {
        !self.scores.is_empty()
    }

    pub fn remaining(&self) -> Duration {
        CALL_TIME.saturating_sub(self.started.elapsed())
    }

    pub fn target(&self) -> Option<&str> {
        self.target.as_deref()
    }

    /// Called on the audio worker, so minimizing the app doesn't stop sampling.
    pub fn observe(&mut self, source: &str, scores: &HashMap<String, f32>) -> bool {
        self.observe_at(source, scores, self.started.elapsed())
    }

    fn observe_at(
        &mut self,
        source: &str,
        scores: &HashMap<String, f32>,
        elapsed: Duration,
    ) -> bool {
        let slot = (elapsed.as_secs_f64() / HOP) as usize;
        if slot >= SLOTS {
            return false;
        }
        for sound in &self.sounds {
            if !self.profile.listens_to(sound, source) {
                continue;
            }
            if let Some(&score) = scores.get(sound) {
                let samples = self
                    .scores
                    .entry(sound.clone())
                    .or_default()
                    .entry(source.to_owned())
                    .or_insert_with(|| vec![0.0; SLOTS]);
                samples[slot] = samples[slot].max(score);
            }
        }
        true
    }

    pub fn finish(self) -> Report {
        let mut rows = Vec::new();
        for sound in self.sounds {
            let current = self.profile.sound_level(&sound);
            let need = trigger_hops_for(Some(&sound), self.profile.min_laugh);
            let sources = self.scores.get(&sound);
            let mut eligible = vec![0.0_f32; SLOTS];
            // As in TriggerWindow, the last frame must hit, along with at least
            // 75% of the window. Merge simultaneous mic and output detections.
            let mut sorted = Vec::with_capacity(need);
            for samples in sources.into_iter().flat_map(|s| s.values()) {
                for (i, window) in samples.windows(need).enumerate() {
                    let end = i + need - 1;
                    if samples[end] < current {
                        continue;
                    }
                    sorted.clear();
                    sorted.extend_from_slice(window);
                    sorted.sort_unstable_by(f32::total_cmp);
                    let level = sorted[need / 4].min(samples[end]);
                    eligible[end] = eligible[end].max(level);
                }
            }
            let moments = count_moments(&eligible, current);
            let mut suggested = current;
            let mut remaining = moments;
            // Leave occasional reactions alone. Find the smallest increase that
            // removes most routine matches, leaving room for isolated loud ones.
            if moments >= 4 {
                let goal = (moments / 4).max(2);
                for percent in ((current * 100.0).round() as u32 + 1)..=90 {
                    let trial = percent as f32 / 100.0;
                    let count = count_moments(&eligible, trial);
                    if count < remaining {
                        remaining = count;
                        suggested = trial;
                    }
                    if remaining <= goal {
                        break;
                    }
                }
            }
            rows.push(SoundResult {
                sound,
                observed: sources.is_some(),
                moments,
                current,
                suggested,
                remaining,
            });
        }
        Report {
            target: self.target,
            rows,
            profile: self.profile,
        }
    }
}

impl Report {
    pub fn still_matches(&self, settings: &Settings) -> bool {
        let key = self.target.as_deref();
        key.is_none_or(|k| k.is_empty() || settings.games.iter().any(|g| g.name == k))
            && settings.profile(key) == &self.profile
            && settings
                .triggers_for(key)
                .eq(self.rows.iter().map(|row| &row.sound))
    }

    pub fn apply(&self, settings: &mut Settings) {
        if !self.still_matches(settings) {
            return;
        }
        for row in &self.rows {
            if row.suggested > row.current {
                settings
                    .profile_mut(self.target.as_deref())
                    .sound_levels
                    .insert(row.sound.clone(), row.suggested);
            }
        }
    }
}

// Count distinct bursts before popup cooldown. One sustained laugh is one moment.
fn count_moments(scores: &[f32], level: f32) -> usize {
    let mut last = None;
    let mut count = 0;
    for (i, &score) in scores.iter().enumerate() {
        if score >= level {
            if last.is_none_or(|prev| i - prev > (1.5 / HOP) as usize) {
                count += 1;
            }
            last = Some(i);
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routine_call_keeps_two_standout_laughs_and_ignores_other_sources() {
        let mut s = Settings::default();
        s.defaults.triggers.push("screaming".into());
        s.defaults
            .set_sound_source("laughter", "out:Speakers", true);
        let mut sample = CallSample::new(&s, Some(""));
        assert_eq!(SLOTS, 1200);
        // A burst every five seconds on both inputs. Two are real highlights.
        for slot in 0..SLOTS {
            let level = if slot % 20 >= 6 {
                0.0
            } else if slot < 40 {
                0.85
            } else {
                0.43
            };
            let at = Duration::from_millis(slot as u64 * 250);
            let scores = HashMap::from([("laughter".into(), level), ("screaming".into(), 0.8)]);
            assert!(sample.observe_at("out:Speakers", &scores, at));
            sample.observe_at("mic", &HashMap::from([("laughter".into(), level)]), at);
        }
        assert!(!sample.observe_at("mic", &HashMap::new(), CALL_TIME));
        let report = sample.finish();
        let row = &report.rows[0];
        assert_eq!((row.moments, row.remaining), (60, 2));
        assert_eq!(row.suggested, 0.44);
        assert!(!report.rows[1].observed);
        report.apply(&mut s);
        assert_eq!(s.detection().sound_level("laughter"), 0.44);
        assert_eq!(s.detection().sound_level("screaming"), 0.30);
        assert_eq!(s.defaults.sound_level("laughter"), 0.30);
    }

    #[test]
    fn silence_short_spikes_and_rare_reactions_do_not_raise_thresholds() {
        let mut s = Settings::default();
        let mut sample = CallSample::new(&s, None);
        let mut scores = vec![0.0; SLOTS];
        scores[4..20].fill(0.7);
        scores[40..50].fill(0.9);
        for i in (100..SLOTS).step_by(20) {
            scores[i] = 0.99;
        }
        sample
            .scores
            .insert("laughter".into(), HashMap::from([("mic".into(), scores)]));
        let report = sample.finish();
        assert_eq!(report.rows[0].moments, 2);
        assert_eq!(report.rows[0].suggested, 0.30);
        s.defaults.threshold = 0.55;
        assert!(!report.still_matches(&s));
        let empty = CallSample::new(&s, None).finish();
        assert!(!empty.rows[0].observed);
        assert_eq!(empty.rows[0].suggested, 0.55);
    }
}
