//! How loud clips are, and the volume change that makes one clip as loud as another.

use crate::model::{Clip, Ns, SECOND};

/// Blocks per second in a [`Waveform`].
pub const BLOCKS_PER_SECOND: u32 = 50;

/// Highest volume a clip can be given: 10 times (+20 dB).
pub const MAX_VOLUME: f64 = 10.0;

/// A file's sound, read once: for each 1/50 s block, the loudest sample
/// (for drawing and for avoiding distortion) and the average power (RMS,
/// for how loud it sounds). Both go from 0 to 1.
#[derive(Clone, Debug, Default)]
pub struct Waveform {
    pub peaks: Vec<f32>,
    pub rms: Vec<f32>,
}

/// Block that holds the moment `t` of the file.
pub fn block_index(t: Ns) -> usize {
    (t as u128 * BLOCKS_PER_SECOND as u128 / SECOND as u128) as usize
}

/// How loud a stretch of sound is at volume 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Level {
    /// Average loudness of the parts that are not quiet.
    pub loudness: f64,
    /// Loudest sample.
    pub peak: f64,
}

/// Measures the part of the file a clip plays. Quiet parts (pauses
/// between words, silence at the ends) are left out, the way loudness
/// meters do, so a clip with pauses isn't thought too quiet.
/// None when the clip has no sound to measure.
pub fn measure(clip: &Clip, wave: &Waveform) -> Option<Level> {
    let a = block_index(clip.inpoint);
    let b = block_index(clip.inpoint + clip.source_len()).max(a + 1);
    let rms = wave.rms.get(a.min(wave.rms.len())..b.min(wave.rms.len()))?;
    let peak = wave
        .peaks
        .get(a.min(wave.peaks.len())..b.min(wave.peaks.len()))?
        .iter()
        .copied()
        .fold(0f32, f32::max) as f64;
    let power = |blocks: &mut dyn Iterator<Item = f64>| {
        let (sum, n) = blocks.fold((0.0, 0usize), |(s, n), r| (s + r * r, n + 1));
        (n > 0).then(|| (sum / n as f64).sqrt())
    };
    // First leave out near-silence (below -60 dB), then anything more than
    // 20 dB below the average of what is left.
    let audible = || rms.iter().map(|&r| r as f64).filter(|&r| r > 0.001);
    let rough = power(&mut audible())?;
    let loudness = power(&mut audible().filter(|&r| r > rough * 0.1))?;
    Some(Level { loudness, peak })
}

/// The volume for a clip measured as `target` so it sounds as loud as the
/// reference (measured as `reference`, played at `reference_volume`).
/// Returns the volume and whether it was held back so the loudest part
/// does not distort.
pub fn matching_volume(reference: Level, reference_volume: f64, target: Level) -> (f64, bool) {
    let wanted = (reference_volume * reference.loudness / target.loudness).min(MAX_VOLUME);
    let safe = if target.peak > 0.0 {
        1.0 / target.peak
    } else {
        MAX_VOLUME
    };
    if wanted > safe {
        (safe, true)
    } else {
        (wanted, false)
    }
}

/// A volume in decibels, as shown to the user.
pub fn to_db(volume: f64) -> f64 {
    if volume <= 0.0 {
        f64::NEG_INFINITY
    } else {
        20.0 * volume.log10()
    }
}

pub fn from_db(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// "+3.5 dB", "-6.0 dB", or "muted".
pub fn db_label(volume: f64) -> String {
    if volume <= 0.0 {
        "muted".into()
    } else {
        format!("{:+.1} dB", to_db(volume))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Lane;

    fn clip(inpoint: Ns, duration: Ns) -> Clip {
        Clip {
            id: 1,
            source: 0,
            lane: Lane::Music,
            linked: false,
            start: 0,
            inpoint,
            duration,
            speed: 1.0,
            group: None,
            volume: 1.0,
            enter: None,
            leave: None,
            look: None,
            under_speech: None,
            crop: None,
            freeze: None,
        }
    }

    /// 1 s at `level` then 1 s of silence then 1 s at `level / 2`.
    fn wave(level: f32) -> Waveform {
        let n = BLOCKS_PER_SECOND as usize;
        let mut rms = vec![level; n];
        rms.extend(vec![0.0; n]);
        rms.extend(vec![level / 2.0; n]);
        let peaks = rms.iter().map(|r| r * 1.4).collect();
        Waveform { peaks, rms }
    }

    #[test]
    fn silence_does_not_count() {
        let w = wave(0.2);
        let all = measure(&clip(0, 3 * SECOND), &w).unwrap();
        let loud_part = measure(&clip(0, SECOND), &w).unwrap();
        assert!((loud_part.loudness - 0.2).abs() < 1e-6);
        // Silence is left out: the average of 0.2 and 0.1, not dragged down to 0.
        let expect = ((0.04 + 0.01) / 2.0f64).sqrt();
        assert!((all.loudness - expect).abs() < 1e-3, "{all:?}");
        assert!((all.peak - 0.28).abs() < 1e-6);
        // Only silence: nothing to measure.
        assert!(measure(&clip(SECOND, SECOND), &w).is_none());
    }

    #[test]
    fn matching_makes_clips_equally_loud() {
        let reference = Level {
            loudness: 0.2,
            peak: 0.6,
        };
        let quiet = Level {
            loudness: 0.05,
            peak: 0.1,
        };
        let (v, held) = matching_volume(reference, 1.0, quiet);
        assert!((v - 4.0).abs() < 1e-9 && !held);
        // The reference itself is turned down: so is the match.
        let (v, _) = matching_volume(reference, 0.5, quiet);
        assert!((v - 2.0).abs() < 1e-9);
        // A loud clip is turned down.
        let loud = Level {
            loudness: 0.4,
            peak: 0.9,
        };
        assert!((matching_volume(reference, 1.0, loud).0 - 0.5).abs() < 1e-9);
        // Never so loud that the peaks distort.
        let spiky = Level {
            loudness: 0.05,
            peak: 0.5,
        };
        assert_eq!(matching_volume(reference, 1.0, spiky), (2.0, true));
    }

    #[test]
    fn decibels() {
        assert!((to_db(2.0) - 6.02).abs() < 0.01);
        assert!((from_db(-6.0206) - 0.5).abs() < 1e-4);
        assert_eq!(db_label(1.0), "+0.0 dB");
        assert_eq!(db_label(0.0), "muted");
    }
}
