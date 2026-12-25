//! "Lower music under speech": finding where someone talks, and how the
//! music's volume follows. Plain Rust, no GStreamer.
//!
//! The talking is found again after every edit (see `Model::music_gains`),
//! so the music keeps following when clips are cut or moved.

use crate::model::{Clip, Ns, SECOND};
use crate::volume::{BLOCKS_PER_SECOND, Waveform};

/// The music is this much quieter while someone talks, unless changed.
pub const DEFAULT_DB: f64 = 12.0;
pub const MIN_DB: f64 = 3.0;
pub const MAX_DB: f64 = 30.0;

/// The music goes down in this time, and is down when the talking starts.
const DOWN: Ns = 400_000_000;
/// It stays down this long after the last word, then comes back up.
const HOLD: Ns = 400_000_000;
const UP: Ns = SECOND;
/// Pauses shorter than this don't bring the music back, so it doesn't pump
/// up and down between sentences. (At least DOWN + HOLD + UP.)
const PAUSE: Ns = 2 * SECOND;

/// A stretch of time, from and to.
pub type Span = (Ns, Ns);
/// Volume at moments of a clip (from its start), in time order. In between
/// it goes in a straight line.
pub type Gains = Vec<(Ns, f64)>;

/// Finds where someone talks in a file: where the sound stands out from the
/// file's own background noise. Steady noise (wind, an engine, a hum) and
/// short clicks don't count.
pub fn find(wave: &Waveform) -> Vec<Span> {
    // Average over 1/10 s.
    let power: Vec<f64> = wave.rms.iter().map(|&r| (r as f64).powi(2)).collect();
    let level: Vec<f64> = (0..power.len())
        .map(|i| {
            let near = &power[i.saturating_sub(2)..(i + 3).min(power.len())];
            (near.iter().sum::<f64>() / near.len() as f64).sqrt()
        })
        .collect();
    let mut heard: Vec<f64> = level.iter().copied().filter(|&l| l > 0.001).collect();
    if heard.is_empty() {
        return Vec::new();
    }
    heard.sort_by(f64::total_cmp);
    let noise = heard[heard.len() / 20];
    let loud = (heard.iter().map(|l| l * l).sum::<f64>() / heard.len() as f64).sqrt();
    let over_noise = if heard[heard.len() / 2] < noise * 1.3 {
        // Much of the file is equally quiet: that is its background.
        noise * 2.5
    } else {
        // A voice without pauses, evened out by the camera or an app, has no
        // background to see: its quietest moments are talking too.
        (noise * 2.5).min(loud * 0.55)
    };
    let threshold = over_noise.max(loud * 0.1).max(0.003);

    let block = SECOND / BLOCKS_PER_SECOND as Ns;
    let mut found: Vec<(Span, usize)> = Vec::new();
    for (i, _) in level.iter().enumerate().filter(|(_, l)| **l > threshold) {
        let (a, b) = (i as Ns * block, (i as Ns + 1) * block);
        match found.last_mut() {
            Some((span, blocks)) if a <= span.1 + SECOND / 2 => {
                span.1 = b;
                *blocks += 1;
            }
            _ => found.push(((a, b), 1)),
        }
    }
    found.retain(|&(_, blocks)| blocks >= 10);
    found.into_iter().map(|(span, _)| span).collect()
}

/// Where a clip talks on the timeline, given where its file does.
pub fn on_timeline<'a>(clip: &'a Clip, spans: &'a [Span]) -> impl Iterator<Item = Span> + 'a {
    let (from, to) = (clip.inpoint, clip.inpoint + clip.source_len());
    let place = move |t: Ns| clip.start + ((t - from) as f64 / clip.speed) as Ns;
    spans
        .iter()
        .filter(move |s| s.0 < to && s.1 > from)
        .map(move |s| (place(s.0.max(from)), place(s.1.min(to))))
}

/// The volume of `music` while the talking in `talk` (on the timeline, any
/// order) goes on. `low` is the volume under speech. None: nobody talks.
pub fn gains(music: &Clip, mut talk: Vec<Span>, low: f64) -> Option<Gains> {
    talk.sort();
    let mut joined: Vec<Span> = Vec::new();
    for (a, b) in talk {
        match joined.last_mut() {
            Some(last) if a <= last.1 + PAUSE => last.1 = last.1.max(b),
            _ => joined.push((a, b)),
        }
    }
    // Shifted by DOWN, so talking at the very start needs no negative times.
    let (start, end) = (music.start + DOWN, music.end() + DOWN);
    let mut points: Gains = Vec::new();
    for (a, b) in joined {
        let dip = [
            (a, 1.0),
            (a + DOWN, low),
            (b + DOWN + HOLD, low),
            (b + DOWN + HOLD + UP, 1.0),
        ];
        if dip[3].0 > start && dip[0].0 < end {
            points.extend(dip);
        }
    }
    if points.is_empty() {
        return None;
    }
    // Only the part inside the clip, with a point at each end.
    let mut out = vec![(0, at(&points, start))];
    out.extend(
        points
            .iter()
            .filter(|p| p.0 > start && p.0 < end)
            .map(|p| (p.0 - start, p.1)),
    );
    out.push((end - start, at(&points, end)));
    Some(out)
}

/// The volume at `t`.
pub fn at(gains: &[(Ns, f64)], t: Ns) -> f64 {
    let i = gains.partition_point(|p| p.0 <= t);
    match (i.checked_sub(1).map(|i| gains[i]), gains.get(i)) {
        (Some(a), Some(b)) => a.1 + (b.1 - a.1) * (t - a.0) as f64 / (b.0 - a.0) as f64,
        (Some(a), None) => a.1,
        (None, Some(b)) => b.1,
        (None, None) => 1.0,
    }
}

/// A clip's whole volume curve: its own volume, its fades and its dips
/// under speech together.
pub fn volume_curve(clip: &Clip, gains: Option<&Gains>) -> Gains {
    let (enter, leave) = clip.transition_lens();
    let mut times = vec![0, enter, clip.duration - leave, clip.duration];
    if let Some(gains) = gains {
        times.extend(gains.iter().map(|g| g.0));
        times.sort();
        times.dedup();
        // A fade during a dip is a curve: a few points in between follow it.
        let between: Vec<Ns> = times
            .windows(2)
            .flat_map(|w| (1..4).map(|i| w[0] + (w[1] - w[0]) * i / 4))
            .collect();
        times.extend(between);
    }
    times.sort();
    times.dedup();
    let dip = |t| gains.map_or(1.0, |g| at(g, t));
    times
        .into_iter()
        .map(|t| (t, clip.volume * clip.fade_at(t) * dip(t)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(start: Ns, inpoint: Ns, duration: Ns) -> Clip {
        serde_json::from_value(serde_json::json!({
            "id": 1, "source": 0, "lane": "Music", "linked": false,
            "start": start, "inpoint": inpoint, "duration": duration,
        }))
        .unwrap()
    }

    /// Seconds of sound: (length, loudness, talking). Talking goes up and
    /// down four times a second, as syllables do.
    fn wave(parts: &[(f64, f64, bool)]) -> Waveform {
        let mut rms = Vec::new();
        for &(secs, level, talk) in parts {
            for i in 0..(secs * BLOCKS_PER_SECOND as f64) as usize {
                let t = i as f64 / BLOCKS_PER_SECOND as f64;
                let syllable = (t * 4.0 * std::f64::consts::PI).sin().abs();
                rms.push((level * if talk { syllable } else { 1.0 }) as f32);
            }
        }
        Waveform {
            peaks: rms.clone(),
            rms,
        }
    }

    fn near(span: Span, a: f64, b: f64) -> bool {
        let close = |t: Ns, s: f64| (t as f64 / 1e9 - s).abs() < 0.15;
        close(span.0, a) && close(span.1, b)
    }

    #[test]
    fn finds_talking_but_not_noise() {
        // Silence, talking, silence, talking.
        let f = find(&wave(&[
            (2.0, 0.0, false),
            (3.0, 0.2, true),
            (4.0, 0.0, false),
            (2.0, 0.1, true),
        ]));
        assert_eq!(f.len(), 2, "{f:?}");
        assert!(near(f[0], 2.0, 5.0) && near(f[1], 9.0, 11.0), "{f:?}");
        // The same over background noise.
        let f = find(&wave(&[
            (2.0, 0.02, false),
            (3.0, 0.2, true),
            (4.0, 0.02, false),
        ]));
        assert!(f.len() == 1 && near(f[0], 2.0, 5.0), "{f:?}");
        // Talking from beginning to end is still talking.
        let f = find(&wave(&[(10.0, 0.2, true)]));
        assert!(f.len() == 1 && near(f[0], 0.0, 10.0), "{f:?}");
        // Also when an app has evened it out, so it is never really quiet.
        let mut even = wave(&[(10.0, 0.15, true)]);
        even.rms.iter_mut().for_each(|r| *r += 0.1);
        let f = find(&even);
        assert!(f.len() == 1 && near(f[0], 0.0, 10.0), "{f:?}");
        // A little talking just above loud noise: only the talking.
        let f = find(&wave(&[
            (7.0, 0.05, false),
            (3.0, 0.25, true),
            (4.0, 0.05, false),
        ]));
        assert!(f.len() == 1 && near(f[0], 7.0, 10.0), "{f:?}");
        // Steady noise, silence, and a click are not.
        assert!(find(&wave(&[(10.0, 0.1, false)])).is_empty());
        assert!(find(&wave(&[(10.0, 0.0, false)])).is_empty());
        assert!(find(&Waveform::default()).is_empty());
        let click = [(3.0, 0.005, false), (0.04, 0.5, false), (3.0, 0.005, false)];
        assert!(find(&wave(&click)).is_empty());
    }

    #[test]
    fn music_dips_around_the_talking() {
        const S: Ns = SECOND;
        let music = clip(10 * S, 0, 20 * S);
        // Talking at 15-17 and 18-19 s (one dip), and far outside the music.
        let talk = vec![(18 * S, 19 * S), (15 * S, 17 * S), (50 * S, 51 * S)];
        let g = gains(&music, talk, 0.25).unwrap();
        for (t, want) in [
            (0.0, 1.0),
            (4.5, 1.0),
            (4.8, 0.625),
            (5.0, 0.25),
            (7.5, 0.25),
            (9.3, 0.25),
            (9.9, 0.625),
            (10.5, 1.0),
            (20.0, 1.0),
        ] {
            let got = at(&g, (t * 1e9) as Ns);
            assert!((got - want).abs() < 1e-6, "{t}: {got}");
        }
        assert!(gains(&music, vec![(S, 2 * S), (40 * S, 41 * S)], 0.25).is_none());
        // Talking from the very start: the music starts low.
        let g = gains(&clip(0, 0, 5 * S), vec![(0, S)], 0.25).unwrap();
        assert_eq!(g[0], (0, 0.25));
    }

    #[test]
    fn talking_follows_the_clip_and_its_speed() {
        const S: Ns = SECOND;
        // Plays 4-8 s of the file, twice as fast, at 10-12 s.
        let mut c = clip(10 * S, 4 * S, 2 * S);
        c.speed = 2.0;
        let spans = [(S, 2 * S), (3 * S, 5 * S), (6 * S, 7 * S), (8 * S, 9 * S)];
        let got: Vec<Span> = on_timeline(&c, &spans).collect();
        assert_eq!(got, [(10 * S, 10 * S + S / 2), (11 * S, 11 * S + S / 2)]);
    }
}
