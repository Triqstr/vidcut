//! The edit itself, as plain data: which pieces of which files sit where.
//!
//! Everything here is pure Rust with no GStreamer, so every editing rule is
//! easy to test. `engine.rs` turns this into a GStreamer timeline for
//! playback, and the window draws it.
//!
//! There are three lanes:
//! - Video: MP4 clips. A clip that still has its sound attached is *linked*
//!   and also shows (and plays) its sound in the Audio lane.
//! - Audio: sound that was separated from a video with Ungroup.
//! - Music: MP3 files.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::effects::{self, Transition};
use crate::speech::{self, Gains, Span};
use crate::titles::Title;

/// Time in nanoseconds.
pub type Ns = u64;
pub const SECOND: Ns = 1_000_000_000;
/// Pieces shorter than this (about one frame) are dropped rather than kept.
pub const MIN_LEN: Ns = 40_000_000;
/// How long a still image shows when it is first added.
pub const IMAGE_DEFAULT: Ns = 5 * SECOND;
/// A still image can be shown for any length; this stands in for "no end".
pub const IMAGE_SOURCE_LEN: Ns = 24 * 3600 * SECOND;
/// How long a freeze frame holds when it is first made.
pub const FREEZE_DEFAULT: Ns = 3 * SECOND;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Lane {
    Video,
    Audio,
    Music,
}

impl Lane {
    pub const ALL: [Lane; 3] = [Lane::Video, Lane::Audio, Lane::Music];

    pub fn name(self) -> &'static str {
        match self {
            Lane::Video => "Video",
            Lane::Audio => "Audio",
            Lane::Music => "MP3",
        }
    }
}

/// Picture size and frame rate of a video file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoFormat {
    pub width: u32,
    pub height: u32,
    pub fps_n: i32,
    pub fps_d: i32,
}

/// An imported file.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub path: PathBuf,
    pub uri: String,
    pub duration: Ns,
    pub has_video: bool,
    pub has_audio: bool,
    /// Size and frame rate, when the file has video.
    pub video: Option<VideoFormat>,
    /// A still picture (JPG, PNG, WebP) rather than a video.
    pub image: bool,
}

impl Source {
    pub fn file_name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

/// A piece of a source file placed on the timeline.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub id: u64,
    /// Index into `Model::sources`.
    pub source: usize,
    pub lane: Lane,
    /// Video clip whose sound is still attached (shows in the Audio lane too).
    pub linked: bool,
    /// Where the piece starts on the timeline.
    pub start: Ns,
    /// Where the piece starts inside the source file.
    pub inpoint: Ns,
    /// Length on the timeline.
    pub duration: Ns,
    /// Playback speed: 2.0 plays twice as fast (and takes half as long).
    #[serde(default = "normal_speed")]
    pub speed: f64,
    /// Clips in the same group are selected and moved together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<u64>,
    /// Sound volume: 1 plays the file as it is, 2 twice as loud, 0 silent.
    #[serde(default = "normal_volume")]
    pub volume: f64,
    /// How the clip arrives and leaves (fades and other transitions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enter: Option<Transition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leave: Option<Transition>,
    /// How the picture is coloured: the key of one of `effects::LOOKS`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<String>,
    /// Music that goes down while someone talks on another track: its
    /// volume then, from 0 to 1. None: it doesn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub under_speech: Option<f64>,
    /// "Zoom and crop": the part of the clip's own picture that fills the
    /// screen (see `crop.rs`). None: the whole picture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<Rect>,
    /// "Freeze frame": the clip holds one picture of its video, the one at
    /// this time in the file. It then works like a still image: `inpoint`
    /// only counts how far into the hold it starts, and `speed` stays 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freeze: Option<Ns>,
}

/// The start or the end of a clip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Start,
    End,
}

fn normal_volume() -> f64 {
    1.0
}

fn normal_speed() -> f64 {
    1.0
}

pub const MIN_SPEED: f64 = 0.1;
pub const MAX_SPEED: f64 = 10.0;

impl Clip {
    pub fn end(&self) -> Ns {
        self.start + self.duration
    }

    pub fn transition(&self, side: Side) -> Option<&Transition> {
        match side {
            Side::Start => self.enter.as_ref(),
            Side::End => self.leave.as_ref(),
        }
    }

    fn transition_mut(&mut self, side: Side) -> &mut Option<Transition> {
        match side {
            Side::Start => &mut self.enter,
            Side::End => &mut self.leave,
        }
    }

    /// Changes how long the transition at one end takes, if it has one.
    pub fn set_transition_len(&mut self, side: Side, len: Ns) -> bool {
        match self.transition_mut(side) {
            Some(t) => {
                t.len = len.clamp(effects::MIN_LEN, effects::MAX_LEN);
                true
            }
            None => false,
        }
    }

    /// The longest the transition at one end can be: it stops where the one
    /// at the other end begins.
    pub fn max_transition_len(&self, side: Side) -> Ns {
        let (enter, leave) = self.transition_lens();
        let other = match side {
            Side::Start => leave,
            Side::End => enter,
        };
        (self.duration - other).clamp(effects::MIN_LEN, effects::MAX_LEN)
    }

    /// How long the transitions at the start and end really take: on a clip
    /// too short for both, they share it.
    pub fn transition_lens(&self) -> (Ns, Ns) {
        let len = |t: &Option<Transition>| t.as_ref().map_or(0, |t| t.len.min(self.duration));
        let (a, b) = (len(&self.enter), len(&self.leave));
        if a + b <= self.duration {
            return (a, b);
        }
        let a = (a as f64 / (a + b) as f64 * self.duration as f64) as Ns;
        (a, self.duration - a)
    }

    /// How loud the sound is `t` into the clip because of its fades, 0 to 1.
    pub fn fade_at(&self, t: Ns) -> f64 {
        let (a, b) = self.transition_lens();
        let part = |t: Ns, len: Ns| {
            if len == 0 {
                1.0
            } else {
                (t as f64 / len as f64).min(1.0)
            }
        };
        part(t, a).min(part(self.duration.saturating_sub(t), b))
    }

    /// How much of the source file this piece plays.
    pub fn source_len(&self) -> Ns {
        (self.duration as f64 * self.speed).round() as Ns
    }

    /// Position in the source file for timeline offset `t` into the clip.
    pub fn source_offset(&self, t: Ns) -> Ns {
        (t as f64 * self.speed).round() as Ns
    }

    /// Whether this clip shows in `lane`.
    pub fn in_lane(&self, lane: Lane) -> bool {
        self.lane == lane || (self.linked && lane == Lane::Audio)
    }

    fn contains_strictly(&self, t: Ns) -> bool {
        t >= self.start + MIN_LEN && t + MIN_LEN <= self.end()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct State {
    clips: Vec<Clip>,
    next_id: u64,
    boxes: Vec<CoverBox>,
    titles: Vec<Title>,
}

/// A coloured box drawn over the video, to hide part of the picture.
/// Position and size are fractions of the picture (0 to 1), so they fit any
/// video size.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CoverBox {
    pub id: u64,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// 0xRRGGBB.
    pub color: u32,
    /// Round: a circle or oval that fills the box.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub round: bool,
    /// When it shows; `end: None` means to the end of the video.
    pub start: Ns,
    pub end: Option<Ns>,
    /// For a moving box: where it is at given moments, in time order. In
    /// between, it glides from one to the next. Empty: it stays at x, y.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<BoxKey>,
}

/// Where a moving box is at one moment, and whether it shows from then on.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoxKey {
    /// Time on the timeline.
    pub t: Ns,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    #[serde(default = "shown")]
    pub visible: bool,
}

fn shown() -> bool {
    true
}

/// A place and size on the picture, as fractions of it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    /// Kept inside the picture and at least `MIN_BOX` big.
    pub fn clamped(self) -> Rect {
        let w = self.w.clamp(MIN_BOX, 1.0);
        let h = self.h.clamp(MIN_BOX, 1.0);
        Rect {
            x: self.x.clamp(0.0, 1.0 - w),
            y: self.y.clamp(0.0, 1.0 - h),
            w,
            h,
        }
    }
}

/// Two keys closer than this are the same moment (about one frame).
pub const KEY_SNAP: Ns = 20_000_000;

/// Smallest box: 2% of the picture each way.
pub const MIN_BOX: f64 = 0.02;

impl CoverBox {
    /// Keeps the box (and every moving point) inside the picture and at
    /// least `MIN_BOX` big, with the points in time order.
    pub fn clamped(mut self) -> Self {
        let r = self.base().clamped();
        (self.x, self.y, self.w, self.h) = (r.x, r.y, r.w, r.h);
        for k in &mut self.keys {
            let r = Rect {
                x: k.x,
                y: k.y,
                w: k.w,
                h: k.h,
            }
            .clamped();
            (k.x, k.y, k.w, k.h) = (r.x, r.y, r.w, r.h);
        }
        self.keys.sort_by_key(|k| k.t);
        self
    }

    /// The still position (used when the box doesn't move).
    pub fn base(&self) -> Rect {
        Rect {
            x: self.x,
            y: self.y,
            w: self.w,
            h: self.h,
        }
    }

    /// Where the box is at `t`, gliding between its points.
    pub fn rect_at(&self, t: Ns) -> Rect {
        let keys = &self.keys;
        let r = |k: &BoxKey| Rect {
            x: k.x,
            y: k.y,
            w: k.w,
            h: k.h,
        };
        match keys.iter().position(|k| k.t > t) {
            _ if keys.is_empty() => self.base(),
            Some(0) => r(&keys[0]),
            None => r(keys.last().unwrap()),
            Some(i) => {
                let (a, b) = (&keys[i - 1], &keys[i]);
                let f = (t - a.t) as f64 / (b.t - a.t).max(1) as f64;
                let mix = |p: f64, q: f64| p + (q - p) * f;
                Rect {
                    x: mix(a.x, b.x),
                    y: mix(a.y, b.y),
                    w: mix(a.w, b.w),
                    h: mix(a.h, b.h),
                }
            }
        }
    }

    /// Whether the box is switched on at `t` (the last point at or before
    /// `t` decides; before the first point, the first one does).
    pub fn visible_at(&self, t: Ns) -> bool {
        self.keys
            .iter()
            .rev()
            .find(|k| k.t <= t)
            .or(self.keys.first())
            .is_none_or(|k| k.visible)
    }

    /// Puts the box at `rect` at moment `t`. A box that doesn't move yet
    /// just moves (and remembers this as its first point).
    pub fn place_at(&mut self, t: Ns, rect: Rect) {
        let rect = rect.clamped();
        let visible = self.visible_at(t);
        if self.keys.is_empty() {
            (self.x, self.y, self.w, self.h) = (rect.x, rect.y, rect.w, rect.h);
        }
        self.set_key(BoxKey {
            t,
            x: rect.x,
            y: rect.y,
            w: rect.w,
            h: rect.h,
            visible,
        });
    }

    /// Switches the box on or off from moment `t`.
    pub fn show_from(&mut self, t: Ns, visible: bool) {
        let r = self.rect_at(t);
        self.set_key(BoxKey {
            t,
            x: r.x,
            y: r.y,
            w: r.w,
            h: r.h,
            visible,
        });
    }

    fn set_key(&mut self, key: BoxKey) {
        self.keys.retain(|k| k.t.abs_diff(key.t) >= KEY_SNAP);
        self.keys.push(key);
        self.keys.sort_by_key(|k| k.t);
    }

    /// Follows `keys` from the first of them on. Points it had after that are
    /// forgotten, except those after `until`.
    pub fn follow(&mut self, keys: Vec<BoxKey>, until: Option<Ns>) {
        let Some(from) = keys.first().map(|k| k.t) else {
            return;
        };
        self.keys
            .retain(|k| k.t + KEY_SNAP <= from || until.is_some_and(|u| k.t > u));
        self.keys.extend(keys);
        self.keys.sort_by_key(|k| k.t);
    }

    /// Forgets the movement: the box stays where it is at `t`, always shown.
    pub fn stop_moving(&mut self, t: Ns) {
        let r = self.rect_at(t);
        (self.x, self.y, self.w, self.h) = (r.x, r.y, r.w, r.h);
        self.keys.clear();
    }

    /// Makes room for `len` of still picture at `at`: what the box did after
    /// that, it does that much later, and in between it stays put.
    fn insert_time(&mut self, at: Ns, len: Ns) {
        let moves = self.keys.iter().any(|k| k.t < at) && self.keys.iter().any(|k| k.t > at);
        let hold = moves.then(|| (self.rect_at(at), self.visible_at(at)));
        for k in self.keys.iter_mut().filter(|k| k.t > at) {
            k.t += len;
        }
        if self.start > at {
            self.start += len;
        }
        self.end = self.end.map(|e| if e > at { e + len } else { e });
        if let Some((r, visible)) = hold {
            for t in [at, at + len] {
                self.set_key(BoxKey {
                    t,
                    x: r.x,
                    y: r.y,
                    w: r.w,
                    h: r.h,
                    visible,
                });
            }
        }
    }

    /// The opposite: `a..b` is gone. False when nothing is left of the box.
    fn remove_time(&mut self, a: Ns, b: Ns) -> bool {
        let cut = |t: Ns| if t <= a { t } else { t.max(b) - (b - a) };
        for k in &mut self.keys {
            k.t = cut(k.t);
        }
        // Of points that are now at the same moment, the last one counts.
        let mut kept: Vec<BoxKey> = Vec::new();
        for k in self.keys.drain(..) {
            if kept.last().is_some_and(|l| l.t == k.t) {
                kept.pop();
            }
            kept.push(k);
        }
        self.keys = kept;
        self.start = cut(self.start);
        self.end = self.end.map(cut);
        self.end.is_none_or(|e| e > self.start)
    }

    /// Where the box ends on a timeline `duration` long.
    pub fn end_in(&self, duration: Ns) -> Ns {
        self.end.unwrap_or(duration).min(duration)
    }

    pub fn shows_at(&self, t: Ns, duration: Ns) -> bool {
        t >= self.start && t < self.end_in(duration).max(self.start + 1)
    }
}

impl State {
    fn new_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn lane_end(&self, lane: Lane) -> Ns {
        self.clips
            .iter()
            .filter(|c| c.in_lane(lane))
            .map(Clip::end)
            .max()
            .unwrap_or(0)
    }

    /// True when no two clips overlap in any lane.
    fn is_valid(&self) -> bool {
        Lane::ALL.iter().all(|&lane| {
            let mut spans: Vec<(Ns, Ns)> = self
                .clips
                .iter()
                .filter(|c| c.in_lane(lane))
                .map(|c| (c.start, c.end()))
                .collect();
            spans.sort();
            spans.windows(2).all(|w| w[0].1 <= w[1].0)
        })
    }

    fn sort(&mut self) {
        self.clips.sort_by_key(|c| (c.start, c.id));
    }

    /// Titles stay with the picture they were put on: when an edit moved the
    /// video under a title's start, the title moves along. (Titles the edit
    /// itself placed are left alone.)
    fn carry_titles(&mut self, old: &State) {
        for i in 0..self.titles.len() {
            let t = &self.titles[i];
            let start = t.start;
            if old.titles.iter().all(|o| o.id != t.id || o.start != start) {
                continue;
            }
            // A title that starts where a freeze frame was just put in stays
            // over the frozen picture.
            let new_freeze = |c: &Clip| {
                c.freeze.is_some()
                    && old.clips.iter().all(|o| o.id != c.id)
                    && (c.start..c.start + MIN_LEN).contains(&start)
            };
            if self.clips.iter().any(new_freeze) {
                continue;
            }
            let on_video = |c: &&Clip| c.lane == Lane::Video;
            let Some(was) = old
                .clips
                .iter()
                .filter(on_video)
                .find(|c| c.start <= start && start < c.end())
            else {
                continue;
            };
            // The moment of the video file under the title, found again in
            // the new edit (in the same clip, or a piece cut from it).
            let moment = was.inpoint + was.source_offset(start - was.start);
            let now = self
                .clips
                .iter()
                .filter(on_video)
                .filter(|c| {
                    c.source == was.source
                        && c.freeze == was.freeze
                        && c.inpoint <= moment
                        && moment < c.inpoint + c.source_len()
                        && (c.id == was.id || old.clips.iter().all(|o| o.id != c.id))
                })
                .min_by_key(|c| (c.id != was.id, c.start.abs_diff(start)));
            if let Some(c) = now {
                let offset = ((moment - c.inpoint) as f64 / c.speed).round() as Ns;
                let to = c.start + offset;
                // Rounding with sped-up clips is not a move.
                if to.abs_diff(start) > 1_000 {
                    self.titles[i].start = to;
                }
            }
        }
    }

    /// A group needs at least two clips; a clip left on its own leaves it.
    fn drop_lone_groups(&mut self) {
        let groups: Vec<Option<u64>> = self.clips.iter().map(|c| c.group).collect();
        for c in &mut self.clips {
            if c.group.is_some() && groups.iter().filter(|&&g| g == c.group).count() < 2 {
                c.group = None;
            }
        }
    }
}

#[derive(Default)]
pub struct Model {
    pub sources: Vec<Source>,
    /// Where someone talks in each file (by position in `sources`), once
    /// its sound has been read. Not part of the edit, so not undone.
    speech: BTreeMap<usize, Vec<Span>>,
    state: State,
    undo: Vec<State>,
    redo: Vec<State>,
}

pub type EditResult<T> = Result<T, String>;

impl Model {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clips(&self) -> &[Clip] {
        &self.state.clips
    }

    /// A copy with only the plain pictures: no sound, boxes, titles, fades or
    /// colour changes. For looking at what is in the video.
    pub fn only_pictures(&self) -> Model {
        let mut state = State::default();
        for c in self.clips().iter().filter(|c| c.lane == Lane::Video) {
            state.clips.push(Clip {
                linked: false,
                enter: None,
                leave: None,
                look: None,
                ..c.clone()
            });
        }
        Model {
            sources: self.sources.clone(),
            state,
            ..Model::default()
        }
    }

    pub fn clip(&self, id: u64) -> Option<&Clip> {
        self.state.clips.iter().find(|c| c.id == id)
    }

    pub fn is_empty(&self) -> bool {
        self.state.clips.is_empty()
    }

    /// True for a clip that shows one still picture: an image, or a freeze
    /// frame.
    pub fn is_still(&self, c: &Clip) -> bool {
        c.freeze.is_some() || self.sources[c.source].image
    }

    /// Length of the whole edit.
    pub fn duration(&self) -> Ns {
        self.state.clips.iter().map(Clip::end).max().unwrap_or(0)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        match self.undo.pop() {
            Some(prev) => {
                self.redo.push(std::mem::replace(&mut self.state, prev));
                true
            }
            None => false,
        }
    }

    pub fn redo(&mut self) -> bool {
        match self.redo.pop() {
            Some(next) => {
                self.undo.push(std::mem::replace(&mut self.state, next));
                true
            }
            None => false,
        }
    }

    /// Runs one edit. If it fails, or would make clips overlap, nothing changes.
    fn edit<T>(&mut self, f: impl FnOnce(&mut State) -> EditResult<T>) -> EditResult<T> {
        let mut next = self.state.clone();
        let out = f(&mut next)?;
        next.drop_lone_groups();
        next.carry_titles(&self.state);
        if !next.is_valid() {
            return Err("That would make clips overlap.".into());
        }
        next.sort();
        self.undo.push(std::mem::replace(&mut self.state, next));
        self.redo.clear();
        Ok(out)
    }

    /// Remembers a file and returns its index. The same file is stored once.
    pub fn add_source(&mut self, source: Source) -> usize {
        if let Some(i) = self.sources.iter().position(|s| s.uri == source.uri) {
            return i;
        }
        self.sources.push(source);
        self.sources.len() - 1
    }

    /// Puts a whole source at the end of its lane.
    pub fn append(&mut self, source: usize) -> EditResult<u64> {
        let src = self.sources.get(source).ok_or("Unknown file.")?.clone();
        self.edit(|s| {
            let (lane, linked) = if src.has_video {
                (Lane::Video, src.has_audio)
            } else if src.has_audio {
                (Lane::Music, false)
            } else {
                return Err(format!("{} has no video or audio.", src.file_name()));
            };
            let mut start = s.lane_end(lane);
            if linked {
                start = start.max(s.lane_end(Lane::Audio));
            }
            let id = s.new_id();
            s.clips.push(Clip {
                id,
                source,
                lane,
                linked,
                start,
                inpoint: 0,
                speed: 1.0,
                group: None,
                volume: 1.0,
                enter: None,
                leave: None,
                look: None,
                under_speech: None,
                crop: None,
                freeze: None,
                duration: if src.image {
                    IMAGE_DEFAULT
                } else {
                    src.duration
                },
            });
            Ok(id)
        })
    }

    /// Cuts clips in two at `at`. Cuts the clips in `ids` that are under `at`;
    /// if none of them is, the clips under `at` on the same tracks as `ids`
    /// (so you can keep cutting after the first cut); and every clip under
    /// `at` if `ids` is empty. Returns the new right-hand pieces.
    pub fn split(&mut self, ids: &[u64], at: Ns) -> EditResult<Vec<u64>> {
        self.edit(|s| split_in(s, ids, at))
    }

    /// Changes the speed of the selected clips (pictures are skipped).
    /// Later clips on the same tracks move so nothing overlaps or leaves a gap.
    pub fn set_speed(&mut self, ids: &[u64], speed: f64) -> EditResult<()> {
        let sources = self.sources.clone();
        self.edit(|s| set_speed_in(s, &sources, ids, speed))
    }

    /// Changes the speed of everything between `a` and `b` on every track,
    /// cutting clips at `a` and `b` first. One undo step.
    pub fn set_speed_range(&mut self, a: Ns, b: Ns, speed: f64) -> EditResult<()> {
        let (a, b) = (a.min(b), a.max(b));
        if b - a < MIN_LEN {
            return Err("Mark a start (I) and an end (O) first.".into());
        }
        let sources = self.sources.clone();
        self.edit(|s| {
            let _ = split_in(s, &[], a);
            let _ = split_in(s, &[], b);
            let ids: Vec<u64> = s
                .clips
                .iter()
                .filter(|c| c.start >= a && c.end() <= b)
                .map(|c| c.id)
                .collect();
            set_speed_in(s, &sources, &ids, speed)
        })
    }

    /// Separates the sound from linked video clips. Returns the new sound clips.
    pub fn ungroup(&mut self, ids: &[u64]) -> EditResult<Vec<u64>> {
        self.edit(|s| {
            let mut new_ids = Vec::new();
            for i in 0..s.clips.len() {
                if !(ids.contains(&s.clips[i].id) && s.clips[i].linked) {
                    continue;
                }
                s.clips[i].linked = false;
                let id = s.new_id();
                // The sound keeps fading in and out along with the picture.
                let sound = |t: &Option<Transition>| {
                    t.as_ref().map(|t| Transition {
                        kind: effects::FADE.into(),
                        len: t.len,
                    })
                };
                let audio = Clip {
                    id,
                    lane: Lane::Audio,
                    linked: false,
                    enter: sound(&s.clips[i].enter),
                    leave: sound(&s.clips[i].leave),
                    look: None,
                    crop: None,
                    ..s.clips[i].clone()
                };
                s.clips.push(audio);
                new_ids.push(id);
            }
            if new_ids.is_empty() {
                return Err("Select a video clip that still has its sound attached.".into());
            }
            Ok(new_ids)
        })
    }

    /// Removes clips, leaving empty space where they were.
    pub fn delete(&mut self, ids: &[u64]) -> EditResult<()> {
        self.edit(|s| {
            let before = s.clips.len();
            s.clips.retain(|c| !ids.contains(&c.id));
            if s.clips.len() == before {
                return Err("Select a clip to delete first.".into());
            }
            Ok(())
        })
    }

    /// Removes clips and closes the space each one leaves in its lane.
    pub fn ripple_delete(&mut self, ids: &[u64]) -> EditResult<()> {
        self.edit(|s| {
            let mut gone: Vec<Clip> = s
                .clips
                .iter()
                .filter(|c| ids.contains(&c.id))
                .cloned()
                .collect();
            if gone.is_empty() {
                return Err("Select a clip to delete first.".into());
            }
            s.clips.retain(|c| !ids.contains(&c.id));
            // Close from the right so earlier positions stay correct.
            gone.sort_by_key(|c| std::cmp::Reverse(c.start));
            for c in gone {
                if let Some(gap) = gap_in(s, c.lane, c.start) {
                    shift_after(s, c.lane, gap)?;
                    // Cover boxes made room for a freeze frame, so they
                    // close up again too.
                    if c.freeze.is_some() {
                        s.boxes.retain_mut(|b| b.remove_time(gap.0, gap.1));
                    }
                }
            }
            Ok(())
        })
    }

    /// The clips that go with `ids`: each clip plus every clip in its group.
    pub fn with_groups(&self, ids: &[u64]) -> Vec<u64> {
        let groups: Vec<u64> = ids
            .iter()
            .filter_map(|&id| self.clip(id).and_then(|c| c.group))
            .collect();
        let mut out: Vec<u64> = ids.to_vec();
        for c in &self.state.clips {
            if c.group.is_some_and(|g| groups.contains(&g)) && !out.contains(&c.id) {
                out.push(c.id);
            }
        }
        out
    }

    /// True when the selection holds two or more clips that are not already
    /// one group.
    pub fn can_group(&self, ids: &[u64]) -> bool {
        let ids = self.with_groups(ids);
        let clips: Vec<&Clip> = ids.iter().filter_map(|&id| self.clip(id)).collect();
        clips.len() >= 2
            && !(clips[0].group.is_some() && clips.iter().all(|c| c.group == clips[0].group))
    }

    /// True when any selected clip is in a group.
    pub fn in_group(&self, ids: &[u64]) -> bool {
        ids.iter()
            .any(|&id| self.clip(id).is_some_and(|c| c.group.is_some()))
    }

    /// Joins the selected clips (and the groups they are in) into one group,
    /// so they are selected and moved together. Returns the group's clips.
    pub fn group(&mut self, ids: &[u64]) -> EditResult<Vec<u64>> {
        if !self.can_group(ids) {
            return Err("Select two or more clips to group (Ctrl+click adds a clip).".into());
        }
        let ids = self.with_groups(ids);
        self.edit(|s| {
            let group = s.clips.iter().filter_map(|c| c.group).max().unwrap_or(0) + 1;
            for c in s.clips.iter_mut().filter(|c| ids.contains(&c.id)) {
                c.group = Some(group);
            }
            Ok(ids.clone())
        })
    }

    /// Breaks up the groups the selected clips are in.
    pub fn ungroup_clips(&mut self, ids: &[u64]) -> EditResult<()> {
        if !self.in_group(ids) {
            return Err("The selected clips are not in a group.".into());
        }
        let ids = self.with_groups(ids);
        self.edit(|s| {
            for c in s.clips.iter_mut().filter(|c| ids.contains(&c.id)) {
                c.group = None;
            }
            Ok(())
        })
    }

    /// True when the clip plays sound (a sound clip, or a video with its
    /// sound still attached).
    pub fn has_sound(&self, id: u64) -> bool {
        self.clip(id).is_some_and(|c| {
            (c.lane != Lane::Video || c.linked) && self.sources[c.source].has_audio
        })
    }

    /// Sets the volume of clips. Each pair is (clip, volume).
    pub fn set_volumes(&mut self, volumes: &[(u64, f64)]) -> EditResult<()> {
        if volumes.is_empty() {
            return Err("Select a clip with sound first.".into());
        }
        self.edit(|s| {
            for &(id, volume) in volumes {
                let c = s
                    .clips
                    .iter_mut()
                    .find(|c| c.id == id)
                    .ok_or("That clip is gone.")?;
                c.volume = volume.clamp(0.0, crate::volume::MAX_VOLUME);
            }
            Ok(())
        })
    }

    /// The music that "Lower music under speech" is about: the selected
    /// clips on the MP3 track, or with none selected, everything there. A
    /// selected clip on the Audio track is only meant when there is no MP3
    /// track to lower: it is more likely the speech, just dragged there.
    pub fn music(&self, selected: &[u64]) -> Vec<u64> {
        let pick = |f: &dyn Fn(&Clip) -> bool| -> Vec<u64> {
            let clips = self.clips().iter().filter(|c| f(c));
            clips.map(|c| c.id).collect()
        };
        let on = |lane| pick(&|c| selected.contains(&c.id) && c.lane == lane);
        [
            on(Lane::Music),
            pick(&|c| c.lane == Lane::Music),
            on(Lane::Audio),
        ]
        .into_iter()
        .find(|ids| !ids.is_empty())
        .unwrap_or_default()
    }

    /// Makes clips go down to `low` (0 to 1) while someone talks on another
    /// track, or stop doing that.
    pub fn set_under_speech(&mut self, ids: &[u64], low: Option<f64>) -> EditResult<()> {
        self.edit(|s| {
            let mut found = false;
            for c in s.clips.iter_mut() {
                if ids.contains(&c.id) && c.lane != Lane::Video {
                    c.under_speech = low.map(|l| l.clamp(0.0, 1.0));
                    found = true;
                }
            }
            found
                .then_some(())
                .ok_or("Add some music (MP3) first.".into())
        })
    }

    /// Remembers where someone talks in a file. Returns whether that
    /// changes how any music plays.
    pub fn set_speech(&mut self, source: usize, spans: Vec<Span>) -> bool {
        let all = |m: &Model| -> Vec<Option<Gains>> {
            m.clips().iter().map(|c| m.music_gains(c)).collect()
        };
        let before = all(self);
        self.speech.insert(source, spans);
        before != all(self)
    }

    /// The clips that make `music` go down when someone talks in them: those
    /// with sound on the other sound track, unless they are such music too.
    fn talkers<'a>(&'a self, music: &'a Clip) -> impl Iterator<Item = &'a Clip> {
        self.clips().iter().filter(move |c| {
            c.under_speech.is_none()
                && c.volume > 0.0
                && !c.in_lane(music.lane)
                && self.has_sound(c.id)
        })
    }

    /// How the volume of `music` follows the talking. None when it doesn't
    /// have to, or nobody talks near it.
    pub fn music_gains(&self, music: &Clip) -> Option<Gains> {
        let low = music.under_speech?;
        let talk = self
            .talkers(music)
            .filter_map(|c| Some(speech::on_timeline(c, self.speech.get(&c.source)?)))
            .flatten()
            .collect();
        speech::gains(music, talk, low)
    }

    /// False while music has to follow the talking in a file whose sound
    /// has not been read yet.
    pub fn speech_ready(&self) -> bool {
        self.clips()
            .iter()
            .filter(|c| c.under_speech.is_some())
            .all(|music| {
                self.talkers(music)
                    .all(|c| self.speech.contains_key(&c.source))
            })
    }

    /// Gives clips a transition (a key of `effects::TRANSITIONS`) at their
    /// start or end, or takes it away. One that was there keeps its length.
    /// Sound on its own can only fade.
    pub fn set_transition(
        &mut self,
        ids: &[u64],
        side: Side,
        kind: Option<&str>,
    ) -> EditResult<()> {
        self.edit(|s| {
            let mut found = false;
            for c in s.clips.iter_mut().filter(|c| ids.contains(&c.id)) {
                found = true;
                let only_sound = c.lane != Lane::Video;
                let slot = c.transition_mut(side);
                *slot = kind.map(|kind| Transition {
                    kind: if only_sound { effects::FADE } else { kind }.into(),
                    len: slot.as_ref().map_or(effects::DEFAULT_LEN, |t| t.len),
                });
            }
            found.then_some(()).ok_or("Select a clip first.".into())
        })
    }

    /// Changes how long the clips' transitions take, where they have one.
    pub fn set_transition_lens(&mut self, ids: &[u64], enter: Ns, leave: Ns) -> EditResult<()> {
        self.edit(|s| {
            let mut found = false;
            for c in s.clips.iter_mut().filter(|c| ids.contains(&c.id)) {
                for (side, len) in [(Side::Start, enter), (Side::End, leave)] {
                    found |= c.set_transition_len(side, len);
                }
            }
            found
                .then_some(())
                .ok_or("Give the clip a fade or transition first.".into())
        })
    }

    /// Changes how long the transition at one end of one clip takes.
    pub fn set_transition_len(&mut self, id: u64, side: Side, len: Ns) -> EditResult<()> {
        self.edit(|s| {
            s.clips
                .iter_mut()
                .find(|c| c.id == id)
                .is_some_and(|c| c.set_transition_len(side, len))
                .then_some(())
                .ok_or("That fade is gone.".into())
        })
    }

    /// Makes a part of the clips' picture fill the screen, or shows the
    /// whole picture again.
    pub fn set_crop(&mut self, ids: &[u64], crop: Option<Rect>) -> EditResult<()> {
        self.edit(|s| {
            let mut found = false;
            for c in s.clips.iter_mut() {
                if ids.contains(&c.id) && c.lane == Lane::Video {
                    c.crop = crop.map(Rect::clamped);
                    found = true;
                }
            }
            found
                .then_some(())
                .ok_or("Select a video or picture first.".into())
        })
    }

    /// Gives videos and pictures a look (a key of `effects::LOOKS`), or
    /// takes it away.
    pub fn set_look(&mut self, ids: &[u64], look: Option<&str>) -> EditResult<()> {
        self.edit(|s| {
            let mut found = false;
            for c in s.clips.iter_mut() {
                if ids.contains(&c.id) && c.lane == Lane::Video {
                    c.look = look.map(Into::into);
                    found = true;
                }
            }
            found
                .then_some(())
                .ok_or("Select a video or picture first.".into())
        })
    }

    pub fn boxes(&self) -> &[CoverBox] {
        &self.state.boxes
    }

    pub fn cover_box(&self, id: u64) -> Option<&CoverBox> {
        self.state.boxes.iter().find(|b| b.id == id)
    }

    /// Adds a cover box (its `id` is ignored) and returns its id.
    pub fn add_box(&mut self, b: CoverBox) -> EditResult<u64> {
        self.edit(|s| {
            let id = s.new_id();
            s.boxes.push(CoverBox { id, ..b.clamped() });
            Ok(id)
        })
    }

    /// Changes one box with `f`, as one undoable edit.
    pub fn change_box(&mut self, id: u64, f: impl FnOnce(&mut CoverBox)) -> EditResult<()> {
        let mut b = self.cover_box(id).cloned().ok_or("That box is gone.")?;
        f(&mut b);
        self.update_box(b)
    }

    /// Replaces a cover box with a changed copy.
    pub fn update_box(&mut self, b: CoverBox) -> EditResult<()> {
        let b = b.clamped();
        if self.cover_box(b.id) == Some(&b) {
            return Err("The box did not change.".into());
        }
        self.edit(|s| {
            let old = s
                .boxes
                .iter_mut()
                .find(|o| o.id == b.id)
                .ok_or("That box is gone.")?;
            *old = b;
            Ok(())
        })
    }

    pub fn delete_box(&mut self, id: u64) -> EditResult<()> {
        self.edit(|s| {
            let before = s.boxes.len();
            s.boxes.retain(|b| b.id != id);
            if s.boxes.len() == before {
                return Err("Select a box first.".into());
            }
            Ok(())
        })
    }

    pub fn titles(&self) -> &[Title] {
        &self.state.titles
    }

    pub fn title(&self, id: u64) -> Option<&Title> {
        self.state.titles.iter().find(|t| t.id == id)
    }

    /// Adds a title (its `id` is ignored) and returns its id.
    pub fn add_title(&mut self, t: Title) -> EditResult<u64> {
        if t.text.trim().is_empty() {
            return Err("Type some text for the title first.".into());
        }
        self.edit(|s| {
            let id = s.new_id();
            s.titles.push(Title { id, ..t.clamped() });
            Ok(id)
        })
    }

    /// Changes one title with `f`, as one undoable edit.
    pub fn change_title(&mut self, id: u64, f: impl FnOnce(&mut Title)) -> EditResult<()> {
        let old = self.title(id).ok_or("That title is gone.")?;
        let mut t = old.clone();
        f(&mut t);
        let t = Title { id, ..t.clamped() };
        if t.text.trim().is_empty() {
            return Err("Type some text for the title first.".into());
        }
        if t == *old {
            return Err("The title did not change.".into());
        }
        self.edit(|s| {
            for o in s.titles.iter_mut().filter(|o| o.id == id) {
                *o = t.clone();
            }
            Ok(())
        })
    }

    /// Moves a title along the timeline; it stays within the edit.
    pub fn move_title(&mut self, id: u64, delta: i64) -> EditResult<()> {
        let last = self.duration().saturating_sub(crate::titles::MIN_TITLE);
        self.change_title(id, |t| {
            t.start = (t.start as i64 + delta).clamp(0, last as i64) as Ns;
        })
    }

    pub fn delete_title(&mut self, id: u64) -> EditResult<()> {
        self.title(id).ok_or("Select a title first.")?;
        self.edit(|s| {
            s.titles.retain(|t| t.id != id);
            Ok(())
        })
    }

    /// Moves clips along the timeline by `delta` nanoseconds (negative = left).
    /// They keep their tracks; a linked video's sound moves with it.
    pub fn move_clips(&mut self, ids: &[u64], delta: i64) -> EditResult<()> {
        self.place_clips(ids, delta, None)
    }

    /// True when the clips are sound on its own, which can go on the Audio
    /// track or the MP3 track.
    pub fn can_change_track(&self, ids: &[u64]) -> bool {
        let mut clips = self.clips().iter().filter(|c| ids.contains(&c.id));
        !ids.is_empty() && clips.all(|c| c.lane != Lane::Video)
    }

    /// Moves clips by `delta`, and to another track when `lane` is given.
    pub fn place_clips(&mut self, ids: &[u64], delta: i64, lane: Option<Lane>) -> EditResult<()> {
        if lane.is_some_and(|l| l == Lane::Video) || lane.is_some() && !self.can_change_track(ids) {
            return Err("Only sound can go on the Audio and MP3 tracks.".into());
        }
        let earliest = self
            .state
            .clips
            .iter()
            .filter(|c| ids.contains(&c.id))
            .map(|c| c.start)
            .min()
            .ok_or("Select a clip to move first.")?;
        // Nothing goes before the start of the timeline.
        let delta = delta.max(-(earliest as i64));
        let moves = |c: &Clip| ids.contains(&c.id) && lane.is_some_and(|l| l != c.lane);
        if delta == 0 && !self.clips().iter().any(moves) {
            return Err("The clip did not move.".into());
        }
        self.edit(|s| {
            for c in s.clips.iter_mut().filter(|c| ids.contains(&c.id)) {
                c.start = (c.start as i64 + delta) as Ns;
                if let Some(lane) = lane.filter(|&l| l != c.lane) {
                    c.lane = lane;
                    // On the Audio track it is the speech, not the music.
                    c.under_speech = None;
                }
            }
            if s.is_valid() {
                return Ok(());
            }
            let on_video_sound = lane == Some(Lane::Audio)
                && s.clips.iter().filter(|c| c.linked).any(|v| {
                    let mut moved = s.clips.iter().filter(|c| ids.contains(&c.id));
                    moved.any(|c| c.start < v.end() && v.start < c.end())
                });
            if on_video_sound {
                Err(
                    "The video's own sound is already there. To put this in its place: click the \
                     video, press U to separate its sound, click the sound and press Delete. Then \
                     drag again."
                        .into(),
                )
            } else {
                Err("Another clip is in the way. Move or delete it first.".into())
            }
        })
    }

    /// Moves clips so the earliest one starts at `t`.
    pub fn move_clips_to(&mut self, ids: &[u64], t: Ns) -> EditResult<()> {
        let earliest = self
            .state
            .clips
            .iter()
            .filter(|c| ids.contains(&c.id))
            .map(|c| c.start)
            .min()
            .ok_or("Select a clip to move first.")?;
        self.move_clips(ids, t as i64 - earliest as i64)
    }

    /// What a freeze frame at `t` would hold: the video clip there, and the
    /// place in its file. At the end of the video or after it (music can go
    /// on longer), that is its last picture.
    pub fn freeze_at(&self, t: Ns) -> EditResult<(u64, Ns)> {
        let videos = || self.clips().iter().filter(|c| c.lane == Lane::Video);
        let c = videos()
            .find(|c| c.start <= t && t < c.end())
            .or_else(|| videos().find(|c| c.end() == t))
            .or_else(|| videos().max_by_key(|c| c.end()).filter(|c| c.end() < t))
            .ok_or("Put the red line on the video first.")?;
        if self.is_still(c) {
            return Err(
                "This picture already stands still. Drag its right edge to show it longer.".into(),
            );
        }
        let at = freeze_place(c, t.min(c.end()));
        let picture = c.inpoint + c.source_offset(at - c.start);
        Ok((
            c.id,
            if at == c.end() {
                // Just before the end.
                picture.saturating_sub(2_000_000).max(c.inpoint)
            } else {
                picture
            },
        ))
    }

    /// Stops the video clip `id` at `t` and holds the picture found at
    /// `picture` in its file for `len`; then the video goes on. What comes
    /// later on the Video and Audio tracks moves along, and so do cover
    /// boxes. The MP3 track plays on, and so does an MP3 on the Audio track
    /// that is playing at that moment. Returns the new clip.
    pub fn freeze_frame(&mut self, id: u64, t: Ns, picture: Ns, len: Ns) -> EditResult<u64> {
        let sources = self.sources.clone();
        let len = len.max(MIN_LEN * 3);
        self.edit(|s| {
            let i = s
                .clips
                .iter()
                .position(|c| c.id == id && c.lane == Lane::Video && c.freeze.is_none())
                .ok_or("The video is not there any more.")?;
            let c = &s.clips[i];
            if t < c.start {
                return Err("Put the red line on the video first.".into());
            }
            let at = freeze_place(c, t.min(c.end()));
            let (first, last) = (at == c.start, at == c.end());
            let frozen = Clip {
                id: s.next_id + 1,
                linked: false,
                start: at,
                inpoint: 0,
                duration: len,
                speed: 1.0,
                volume: 1.0,
                enter: c.enter.clone().filter(|_| first),
                leave: c.leave.clone().filter(|_| last),
                under_speech: None,
                freeze: Some(picture),
                ..c.clone()
            };
            s.next_id += 1;
            // The freeze frame is now the outer end, so it has the transition.
            if first {
                s.clips[i].enter = None;
            }
            if last {
                s.clips[i].leave = None;
            }
            // Cut the video, and any separated sound of a video there.
            let cut: Vec<u64> = s
                .clips
                .iter()
                .filter(|c| c.lane != Lane::Music && c.contains_strictly(at))
                .filter(|c| sources[c.source].has_video)
                .map(|c| c.id)
                .collect();
            if !cut.is_empty() {
                split_in(s, &cut, at)?;
            }
            for c in s.clips.iter_mut() {
                if c.lane != Lane::Music && c.start + MIN_LEN > at {
                    c.start += len;
                }
            }
            for b in &mut s.boxes {
                b.insert_time(at, len);
            }
            let id = frozen.id;
            s.clips.push(frozen);
            Ok(id)
        })
    }

    /// Changes how long an image or a freeze frame shows. Later clips on the Video and
    /// Audio tracks move with it so picture and sound stay together; the MP3
    /// track is left as it is.
    pub fn set_image_length(&mut self, id: u64, length: Ns) -> EditResult<()> {
        if !self.clip(id).is_some_and(|c| self.is_still(c)) {
            return Err("Only pictures can be made longer or shorter.".into());
        }
        let length = length.max(MIN_LEN * 3);
        self.edit(|s| {
            let i = s
                .clips
                .iter()
                .position(|c| c.id == id)
                .ok_or("No such clip.")?;
            let old_end = s.clips[i].end();
            let new_end = s.clips[i].start + length;
            if new_end == old_end {
                return Err("The length did not change.".into());
            }
            s.clips[i].duration = length;
            if s.clips[i].freeze.is_some() {
                if new_end > old_end {
                    for b in &mut s.boxes {
                        b.insert_time(old_end, new_end - old_end);
                    }
                } else {
                    s.boxes.retain_mut(|b| b.remove_time(new_end, old_end));
                }
            }
            for c in s.clips.iter_mut() {
                if c.id != id && c.lane != Lane::Music && c.start >= old_end {
                    c.start = c.start + new_end - old_end;
                }
            }
            if s.is_valid() {
                Ok(())
            } else {
                Err("There is no room to make the picture longer there.".into())
            }
        })
    }

    /// The empty stretch in `lane` around time `t`, if `t` is in empty space
    /// with a clip somewhere after it.
    pub fn gap_at(&self, lane: Lane, t: Ns) -> Option<(Ns, Ns)> {
        gap_in(&self.state, lane, t)
    }

    /// Closes one empty stretch in one lane: clips after it in that lane move left.
    pub fn close_gap(&mut self, lane: Lane, t: Ns) -> EditResult<()> {
        self.edit(|s| {
            let gap = gap_in(s, lane, t).ok_or("There is no empty space there.")?;
            shift_after(s, lane, gap)
        })
    }

    /// Closes every stretch where all lanes are empty, so nothing goes out of sync.
    pub fn close_all_gaps(&mut self) -> EditResult<()> {
        self.edit(|s| {
            let gaps = common_gaps(s);
            if gaps.is_empty() {
                return Err("There is no empty space to remove.".into());
            }
            for c in &mut s.clips {
                let shift: Ns = gaps
                    .iter()
                    .filter(|g| g.1 <= c.start)
                    .map(|g| g.1 - g.0)
                    .sum();
                c.start -= shift;
            }
            Ok(())
        })
    }

    /// Cuts out `a..b` from every lane and pulls everything after it left.
    pub fn delete_range(&mut self, a: Ns, b: Ns) -> EditResult<()> {
        let (a, b) = (a.min(b), a.max(b));
        if b - a < MIN_LEN {
            return Err("Mark a start (I) and an end (O) first.".into());
        }
        self.edit(|s| {
            let len = b - a;
            let mut out = Vec::new();
            let old = std::mem::take(&mut s.clips);
            for c in old {
                if c.end() <= a {
                    out.push(c);
                } else if c.start >= b {
                    out.push(Clip {
                        start: c.start - len,
                        ..c
                    });
                } else {
                    // The clip overlaps the range: keep what is left on each side.
                    // Transitions stay at its ends, not at the join in the middle.
                    let both = c.start + MIN_LEN <= a && b + MIN_LEN <= c.end();
                    if c.start + MIN_LEN <= a {
                        out.push(Clip {
                            duration: a - c.start,
                            leave: c.leave.clone().filter(|_| !both),
                            ..c.clone()
                        });
                    }
                    if b + MIN_LEN <= c.end() {
                        let id = if c.start < a { s.new_id() } else { c.id };
                        out.push(Clip {
                            id,
                            start: a,
                            inpoint: c.inpoint + c.source_offset(b - c.start),
                            duration: c.end() - b,
                            enter: c.enter.clone().filter(|_| !both),
                            ..c
                        });
                    }
                }
            }
            s.clips = out;
            // Titles in the range go too; ones partly in it keep the rest.
            let cut = |t: Ns| if t <= a { t } else { t.max(b) - len };
            for t in &mut s.titles {
                let (from, to) = (cut(t.start), cut(t.end()));
                if t.start < b && t.end() > a {
                    t.duration = to - from;
                }
                t.start = from;
            }
            s.titles.retain(|t| t.duration >= crate::titles::MIN_TITLE);
            Ok(())
        })
    }
}

/// What a saved project (.vidcut file) holds.
#[derive(Debug, Serialize, Deserialize)]
pub struct ProjectFile {
    pub format: String,
    pub version: u32,
    /// The files used, in order; clips refer to them by position.
    pub sources: Vec<PathBuf>,
    pub clips: Vec<Clip>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub boxes: Vec<CoverBox>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub titles: Vec<Title>,
    /// Where someone talks in each file, so music goes down right after
    /// opening, before the sound has been read again. Only kept when used.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub speech: BTreeMap<usize, Vec<Span>>,
}

pub const PROJECT_FORMAT: &str = "vidcut-project";
pub const PROJECT_VERSION: u32 = 1;

impl Model {
    /// The project as it would be saved. Undo history is not saved.
    pub fn to_file(&self) -> ProjectFile {
        ProjectFile {
            format: PROJECT_FORMAT.into(),
            version: PROJECT_VERSION,
            sources: self.sources.iter().map(|s| s.path.clone()).collect(),
            clips: self.state.clips.clone(),
            boxes: self.state.boxes.clone(),
            titles: self.state.titles.clone(),
            speech: if self.clips().iter().any(|c| c.under_speech.is_some()) {
                self.speech.clone()
            } else {
                BTreeMap::new()
            },
        }
    }

    /// Rebuilds a project from a saved file. `sources` are the files of
    /// `file.sources`, read again, in the same order.
    pub fn from_file(file: &ProjectFile, sources: Vec<Source>) -> EditResult<Model> {
        if file.format != PROJECT_FORMAT {
            return Err("This is not a project from Ward's Video Editor.".into());
        }
        if file.version > PROJECT_VERSION {
            return Err("This project was saved by a newer version.".into());
        }
        if sources.len() != file.sources.len() {
            return Err("Some files of this project could not be read.".into());
        }
        let mut clips = file.clips.clone();
        for c in &mut clips {
            let src = sources
                .get(c.source)
                .ok_or("The project refers to a file it doesn't list.")?;
            // A file can read a few milliseconds shorter on another system: trim to fit.
            let length = if c.freeze.is_some() {
                IMAGE_SOURCE_LEN
            } else {
                src.duration
            };
            if c.inpoint >= length {
                return Err(format!(
                    "{} is shorter than when it was edited.",
                    src.file_name()
                ));
            }
            if let Some(at) = c.freeze {
                if !src.has_video || src.image {
                    return Err(format!("{} is not a video.", src.file_name()));
                }
                c.freeze = Some(at.min(src.duration));
                c.speed = 1.0;
                c.linked = false;
                c.lane = Lane::Video;
            }
            c.speed = c.speed.clamp(MIN_SPEED, MAX_SPEED);
            c.volume = c.volume.clamp(0.0, crate::volume::MAX_VOLUME);
            c.under_speech = c.under_speech.map(|l| l.clamp(0.0, 1.0));
            c.crop = c.crop.map(Rect::clamped);
            c.duration = c
                .duration
                .min(((length - c.inpoint) as f64 / c.speed) as Ns);
            if c.linked && !(src.has_video && src.has_audio) {
                c.linked = false;
            }
        }
        let boxes: Vec<CoverBox> = file.boxes.iter().map(|b| b.clone().clamped()).collect();
        let titles: Vec<Title> = file.titles.iter().map(|t| t.clone().clamped()).collect();
        let next_id = clips
            .iter()
            .map(|c| c.id)
            .chain(boxes.iter().map(|b| b.id))
            .chain(titles.iter().map(|t| t.id))
            .max()
            .unwrap_or(0);
        let mut state = State {
            clips,
            next_id,
            boxes,
            titles,
        };
        if !state.is_valid() {
            return Err("The project has clips on top of each other.".into());
        }
        state.sort();
        let mut speech = file.speech.clone();
        speech.retain(|&i, spans| {
            let end = sources.get(i).map_or(0, |s| s.duration + SECOND);
            spans.iter().all(|&(a, b)| a < b && b <= end)
        });
        Ok(Model {
            sources,
            speech,
            state,
            undo: Vec::new(),
            redo: Vec::new(),
        })
    }
}

/// Where on the timeline a freeze frame at `t` goes: at `t`, or at the start
/// or end of the clip when that is (almost) there.
fn freeze_place(c: &Clip, t: Ns) -> Ns {
    if c.contains_strictly(t) {
        t
    } else if t.saturating_sub(c.start) < c.end().saturating_sub(t) {
        c.start
    } else {
        c.end()
    }
}

/// See `Model::split`.
fn split_in(s: &mut State, ids: &[u64], at: Ns) -> EditResult<Vec<u64>> {
    let under: Vec<usize> = (0..s.clips.len())
        .filter(|&i| s.clips[i].contains_strictly(at))
        .collect();
    let selected: Vec<usize> = under
        .iter()
        .copied()
        .filter(|&i| ids.contains(&s.clips[i].id))
        .collect();
    let lanes: Vec<Lane> = s
        .clips
        .iter()
        .filter(|c| ids.contains(&c.id))
        .map(|c| c.lane)
        .collect();
    let targets: Vec<usize> = if ids.is_empty() {
        under
    } else if !selected.is_empty() {
        selected
    } else {
        under
            .into_iter()
            .filter(|&i| lanes.contains(&s.clips[i].lane))
            .collect()
    };
    if targets.is_empty() {
        return Err("Nothing to cut under the playhead.".into());
    }
    let mut new_ids = Vec::new();
    for i in targets {
        let id = s.new_id();
        let left = &mut s.clips[i];
        let cut = at - left.start;
        let right = Clip {
            id,
            start: at,
            inpoint: left.inpoint + left.source_offset(cut),
            duration: left.duration - cut,
            enter: None,
            ..left.clone()
        };
        left.duration = cut;
        // No transition at the cut: only at the ends of the old clip.
        left.leave = None;
        s.clips.push(right);
        new_ids.push(id);
    }
    Ok(new_ids)
}

/// See `Model::set_speed`.
fn set_speed_in(s: &mut State, sources: &[Source], ids: &[u64], speed: f64) -> EditResult<()> {
    if !(MIN_SPEED..=MAX_SPEED).contains(&speed) {
        return Err(format!(
            "Speed must be between {MIN_SPEED}× and {MAX_SPEED}×."
        ));
    }
    let mut targets: Vec<usize> = (0..s.clips.len())
        .filter(|&i| {
            let c = &s.clips[i];
            ids.contains(&c.id) && c.freeze.is_none() && !sources[c.source].image
        })
        .collect();
    if targets.is_empty() {
        return Err("Select a video or sound clip, or mark a range, to change its speed.".into());
    }
    // Right to left, so each move is measured from where things are now.
    targets.sort_by_key(|&i| std::cmp::Reverse(s.clips[i].start));
    let mut changed = false;
    for i in targets {
        let c = &s.clips[i];
        let (id, old_end, source_len) = (c.id, c.end(), c.source_len());
        // Later clips on this clip's own tracks move along.
        let lanes: Vec<Lane> = Lane::ALL.into_iter().filter(|&l| c.in_lane(l)).collect();
        let new_len = ((source_len as f64 / speed).round() as Ns).max(MIN_LEN);
        if new_len == c.duration && (c.speed - speed).abs() < 1e-9 {
            continue;
        }
        changed = true;
        let new_end = c.start + new_len;
        s.clips[i].speed = speed;
        s.clips[i].duration = new_len;
        for other in s.clips.iter_mut() {
            if other.id != id && other.start >= old_end && lanes.iter().any(|&l| other.in_lane(l)) {
                other.start = other.start + new_end - old_end;
            }
        }
    }
    if !changed {
        return Err("That is already the speed.".into());
    }
    if s.is_valid() {
        Ok(())
    } else {
        Err("There is no room to slow that down: another clip is in the way.".into())
    }
}

/// See `Model::gap_at`.
fn gap_in(s: &State, lane: Lane, t: Ns) -> Option<(Ns, Ns)> {
    let in_lane = || s.clips.iter().filter(move |c| c.in_lane(lane));
    if in_lane().any(|c| c.start <= t && t < c.end()) {
        return None;
    }
    let end = in_lane().map(|c| c.start).filter(|&st| st > t).min()?;
    let start = in_lane()
        .map(Clip::end)
        .filter(|&e| e <= t)
        .max()
        .unwrap_or(0);
    Some((start, end))
}

/// Moves every clip in `lane` that starts at or after the gap's end left by the gap's length.
fn shift_after(s: &mut State, lane: Lane, (start, end): (Ns, Ns)) -> EditResult<()> {
    let len = end - start;
    for c in s
        .clips
        .iter_mut()
        .filter(|c| c.in_lane(lane) && c.start >= end)
    {
        c.start -= len;
    }
    if s.is_valid() {
        Ok(())
    } else {
        Err("Can't close that space: linked video would overlap. Ungroup it first.".into())
    }
}

/// Stretches from 0 to the end where every lane is empty.
fn common_gaps(s: &State) -> Vec<(Ns, Ns)> {
    let mut spans: Vec<(Ns, Ns)> = s.clips.iter().map(|c| (c.start, c.end())).collect();
    spans.sort();
    let mut gaps = Vec::new();
    let mut covered = 0;
    for (st, en) in spans {
        if st > covered {
            gaps.push((covered, st));
        }
        covered = covered.max(en);
    }
    gaps
}

/// Formats a time as M:SS.t, or H:MM:SS.t past an hour.
pub fn format_time(t: Ns) -> String {
    let tenths = t / 100_000_000;
    let secs = tenths / 10;
    let (h, m, s, d) = (secs / 3600, (secs / 60) % 60, secs % 60, tenths % 10);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}.{d}")
    } else {
        format!("{m}:{s:02}.{d}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Ns = SECOND;

    fn source(name: &str, secs: u64, video: bool, audio: bool) -> Source {
        Source {
            path: PathBuf::from(format!("/tmp/{name}")),
            uri: format!("file:///tmp/{name}"),
            duration: secs * S,
            has_video: video,
            has_audio: audio,
            video: None,
            image: false,
        }
    }

    /// Model with one 10 s MP4 (video + sound) at 0.
    fn one_video() -> (Model, u64) {
        let mut m = Model::new();
        let src = m.add_source(source("a.mp4", 10, true, true));
        let id = m.append(src).unwrap();
        (m, id)
    }

    fn spans(m: &Model, lane: Lane) -> Vec<(Ns, Ns)> {
        m.clips()
            .iter()
            .filter(|c| c.in_lane(lane))
            .map(|c| (c.start / S, c.end() / S))
            .collect()
    }

    #[test]
    fn formats_times() {
        assert_eq!(format_time(0), "0:00.0");
        assert_eq!(format_time(65_430_000_000), "1:05.4");
        assert_eq!(format_time((3600 + 123) * S), "1:02:03.0");
    }

    #[test]
    fn append_places_files_in_lanes() {
        let mut m = Model::new();
        let v = m.add_source(source("a.mp4", 10, true, true));
        let mp3 = m.add_source(source("b.mp3", 4, false, true));
        assert_eq!(m.add_source(source("a.mp4", 10, true, true)), v);
        m.append(v).unwrap();
        m.append(v).unwrap();
        m.append(mp3).unwrap();
        assert_eq!(spans(&m, Lane::Video), vec![(0, 10), (10, 20)]);
        assert_eq!(spans(&m, Lane::Audio), vec![(0, 10), (10, 20)]);
        assert_eq!(spans(&m, Lane::Music), vec![(0, 4)]);
        assert_eq!(m.duration(), 20 * S);
    }

    #[test]
    fn video_without_sound_is_not_linked() {
        let mut m = Model::new();
        let v = m.add_source(source("silent.mp4", 5, true, false));
        let id = m.append(v).unwrap();
        assert!(!m.clip(id).unwrap().linked);
        assert!(spans(&m, Lane::Audio).is_empty());
    }

    #[test]
    fn split_cuts_at_playhead() {
        let (mut m, id) = one_video();
        let new = m.split(&[], 4 * S).unwrap();
        assert_eq!(new.len(), 1);
        let left = m.clip(id).unwrap();
        let right = m.clip(new[0]).unwrap();
        assert_eq!((left.start, left.duration), (0, 4 * S));
        assert_eq!(
            (right.start, right.inpoint, right.duration),
            (4 * S, 4 * S, 6 * S)
        );
        assert!(right.linked);
    }

    #[test]
    fn split_only_selected_clip() {
        let (mut m, id) = one_video();
        let audio = m.ungroup(&[id]).unwrap()[0];
        m.split(&[audio], 3 * S).unwrap();
        assert_eq!(spans(&m, Lane::Video), vec![(0, 10)]);
        assert_eq!(spans(&m, Lane::Audio), vec![(0, 3), (3, 10)]);
    }

    #[test]
    fn cut_twice_with_first_piece_still_selected() {
        // Select the clip, cut at 3 s, move to 6 s, cut again: the second cut
        // lands on the right-hand piece even though the left one is selected.
        let mut m = Model::new();
        let v = m.add_source(source("a.mp4", 10, true, true));
        let mp3 = m.add_source(source("b.mp3", 10, false, true));
        let id = m.append(v).unwrap();
        m.append(mp3).unwrap();
        m.split(&[id], 3 * S).unwrap();
        m.split(&[id], 6 * S).unwrap();
        assert_eq!(spans(&m, Lane::Video), vec![(0, 3), (3, 6), (6, 10)]);
        assert_eq!(spans(&m, Lane::Music), vec![(0, 10)], "MP3 left alone");
        let middle = m.clips().iter().find(|c| c.start == 3 * S).unwrap().id;
        m.ripple_delete(&[middle]).unwrap();
        assert_eq!(spans(&m, Lane::Video), vec![(0, 3), (3, 7)]);
    }

    #[test]
    fn split_at_edge_or_empty_space_fails() {
        let (mut m, _) = one_video();
        assert!(m.split(&[], 0).is_err());
        assert!(m.split(&[], 10 * S).is_err());
        assert!(m.split(&[], 12 * S).is_err());
        assert!(!m.can_redo());
        assert_eq!(m.clips().len(), 1);
    }

    #[test]
    fn ungroup_then_delete_either_part() {
        let (mut m, id) = one_video();
        let audio = m.ungroup(&[id]).unwrap()[0];
        assert_eq!(m.clip(audio).unwrap().lane, Lane::Audio);
        assert!(!m.clip(id).unwrap().linked);
        assert!(m.ungroup(&[id]).is_err(), "already ungrouped");

        m.delete(&[audio]).unwrap();
        assert_eq!(spans(&m, Lane::Video), vec![(0, 10)]);
        assert!(spans(&m, Lane::Audio).is_empty());

        m.undo();
        m.delete(&[id]).unwrap();
        assert!(spans(&m, Lane::Video).is_empty());
        assert_eq!(spans(&m, Lane::Audio), vec![(0, 10)]);
    }

    #[test]
    fn delete_section_and_close_gap() {
        let (mut m, _) = one_video();
        m.split(&[], 3 * S).unwrap();
        let mid = m.split(&[], 5 * S).unwrap()[0];
        // The middle piece is the one from 3 s to 5 s.
        let middle = m.clips().iter().find(|c| c.start == 3 * S).unwrap().id;
        assert_ne!(middle, mid);
        m.delete(&[middle]).unwrap();
        assert_eq!(spans(&m, Lane::Video), vec![(0, 3), (5, 10)]);
        assert_eq!(m.gap_at(Lane::Video, 4 * S), Some((3 * S, 5 * S)));
        assert_eq!(m.gap_at(Lane::Video, 6 * S), None);
        m.close_gap(Lane::Video, 4 * S).unwrap();
        assert_eq!(spans(&m, Lane::Video), vec![(0, 3), (3, 8)]);
        assert_eq!(spans(&m, Lane::Audio), vec![(0, 3), (3, 8)]);
        assert_eq!(m.duration(), 8 * S);
    }

    #[test]
    fn ripple_delete_closes_space() {
        let (mut m, id) = one_video();
        let right = m.split(&[], 4 * S).unwrap()[0];
        m.ripple_delete(&[id]).unwrap();
        let c = m.clip(right).unwrap();
        assert_eq!((c.start, c.inpoint, c.duration), (0, 4 * S, 6 * S));
    }

    #[test]
    fn closing_audio_gap_moves_only_detached_sound() {
        // Video A (linked) 0-10, video B ungrouped 10-20; delete B's sound 10-15 piece.
        let mut m = Model::new();
        let v = m.add_source(source("a.mp4", 10, true, true));
        m.append(v).unwrap();
        let b = m.append(v).unwrap();
        let b_audio = m.ungroup(&[b]).unwrap()[0];
        let tail = m.split(&[b_audio], 15 * S).unwrap()[0];
        m.delete(&[b_audio]).unwrap();
        assert_eq!(spans(&m, Lane::Audio), vec![(0, 10), (15, 20)]);
        // Closing moves only the detached sound; it may move left into the gap.
        m.close_gap(Lane::Audio, 12 * S).unwrap();
        assert_eq!(m.clip(tail).unwrap().start, 10 * S);
        assert_eq!(spans(&m, Lane::Video), vec![(0, 10), (10, 20)]);
    }

    #[test]
    fn closing_gap_refuses_to_overlap_linked_sound() {
        let mut m = Model::new();
        let v = m.add_source(source("a.mp4", 10, true, true));
        m.append(v).unwrap();
        let b = m.append(v).unwrap();
        m.append(v).unwrap();
        m.ungroup(&[b]).unwrap();
        m.delete(&[b]).unwrap(); // B's picture gone, its sound stays at 10-20
        let before = m.clips().to_vec();
        assert!(m.close_gap(Lane::Video, 12 * S).is_err());
        assert_eq!(m.clips(), &before[..]);
    }

    #[test]
    fn close_all_gaps_keeps_lanes_in_sync() {
        let mut m = Model::new();
        let v = m.add_source(source("a.mp4", 10, true, true));
        let mp3 = m.add_source(source("b.mp3", 3, false, true));
        m.append(v).unwrap();
        m.append(mp3).unwrap();
        m.split(&[], 2 * S).unwrap(); // cuts video and music at 2 s
        let pieces: Vec<u64> = m
            .clips()
            .iter()
            .filter(|c| c.start == 2 * S && c.lane == Lane::Video)
            .map(|c| c.id)
            .collect();
        m.split(&pieces, 6 * S).unwrap();
        let middle: Vec<u64> = m
            .clips()
            .iter()
            .filter(|c| c.start == 2 * S)
            .map(|c| c.id)
            .collect();
        m.delete(&middle).unwrap();
        // Video 0-2, 6-10; MP3 0-2. Empty everywhere from 2 to 6.
        m.close_all_gaps().unwrap();
        assert_eq!(spans(&m, Lane::Video), vec![(0, 2), (2, 6)]);
        assert_eq!(spans(&m, Lane::Music), vec![(0, 2)]);
        assert!(m.close_all_gaps().is_err());
    }

    #[test]
    fn delete_range_cuts_every_lane() {
        let mut m = Model::new();
        let v = m.add_source(source("a.mp4", 10, true, true));
        let mp3 = m.add_source(source("b.mp3", 8, false, true));
        let vid = m.append(v).unwrap();
        m.append(mp3).unwrap();
        m.delete_range(7 * S, 3 * S).unwrap();
        assert_eq!(spans(&m, Lane::Video), vec![(0, 3), (3, 6)]);
        assert_eq!(spans(&m, Lane::Music), vec![(0, 3), (3, 4)]);
        let right = m
            .clips()
            .iter()
            .find(|c| c.lane == Lane::Video && c.start == 3 * S)
            .unwrap();
        assert_eq!(right.inpoint, 7 * S);
        assert_ne!(right.id, vid);
        assert!(m.delete_range(S, S).is_err());
    }

    #[test]
    fn delete_range_removes_whole_clips_inside() {
        let mut m = Model::new();
        let v = m.add_source(source("a.mp4", 2, true, true));
        m.append(v).unwrap();
        m.append(v).unwrap();
        m.append(v).unwrap();
        m.delete_range(2 * S, 4 * S).unwrap();
        assert_eq!(spans(&m, Lane::Video), vec![(0, 2), (2, 4)]);
    }

    #[test]
    fn undo_and_redo() {
        let (mut m, _) = one_video();
        let before = m.clips().to_vec();
        m.split(&[], 5 * S).unwrap();
        let after = m.clips().to_vec();
        assert!(m.undo());
        assert_eq!(m.clips(), &before[..]);
        assert!(m.redo());
        assert_eq!(m.clips(), &after[..]);
        assert!(!m.redo());
        // A new edit clears redo.
        m.undo();
        m.delete_range(0, S).unwrap();
        assert!(!m.can_redo());
        assert!(m.undo() && m.undo() && !m.undo());
        assert!(m.is_empty());
    }

    /// 10 s video cut at 3 s and 6 s, middle piece deleted: pieces at 0-3 and 6-10.
    fn two_pieces() -> (Model, u64, u64) {
        let (mut m, id) = one_video();
        let right = m.split(&[id], 6 * S).unwrap()[0];
        let middle = m.split(&[id], 3 * S).unwrap()[0];
        m.delete(&[middle]).unwrap();
        (m, id, right)
    }

    #[test]
    fn grouped_clips_move_together() {
        let (mut m, left, right) = two_pieces();
        assert!(!m.can_group(&[left]), "one clip is not a group");
        assert!(m.can_group(&[left, right]));
        let members = m.group(&[left, right]).unwrap();
        assert_eq!(members.len(), 2);
        assert!(!m.can_group(&[left, right]), "already one group");
        // Picking one clip brings the whole group.
        let picked = m.with_groups(&[right]);
        assert!(picked.contains(&left) && picked.contains(&right));
        m.move_clips(&picked, 2 * S as i64).unwrap();
        assert_eq!(spans(&m, Lane::Video), vec![(2, 5), (8, 12)]);
        assert_eq!(spans(&m, Lane::Audio), vec![(2, 5), (8, 12)]);
        // Undo goes back to before the move, then before the group.
        assert!(m.undo());
        assert!(m.in_group(&[left]));
        assert!(m.undo());
        assert!(!m.in_group(&[left]));
    }

    #[test]
    fn groups_survive_cuts_and_break_up() {
        let (mut m, left, right) = two_pieces();
        let g = m.group(&[left, right]).unwrap();
        // Separating the sound and cutting keep every piece in the group.
        m.ungroup(&g).unwrap();
        let cut = m.split(&m.with_groups(&[right]), 8 * S).unwrap();
        let all = m.with_groups(&[left]);
        assert_eq!(all.len(), 2 * 3, "3 video and 3 sound pieces");
        assert!(all.contains(&cut[0]));
        // Grouping a clip with another group joins them into one.
        let src = m.add_source(source("b.mp3", 4, false, true));
        let song = m.append(src).unwrap();
        m.group(&[song, left]).unwrap();
        assert_eq!(m.with_groups(&[song]).len(), 7);
        // Breaking up the group frees every clip in it.
        m.ungroup_clips(&[song]).unwrap();
        assert!(!m.in_group(&all));
        assert!(m.ungroup_clips(&[song]).is_err());
    }

    #[test]
    fn last_clip_of_a_group_leaves_it() {
        let (mut m, left, right) = two_pieces();
        m.group(&[left, right]).unwrap();
        m.delete(&[right]).unwrap();
        assert!(!m.in_group(&[left]));
        // Groups are saved in the project file and come back.
        let (mut m, left, right) = two_pieces();
        m.group(&[left, right]).unwrap();
        let json = serde_json::to_string(&m.to_file()).unwrap();
        let back: ProjectFile = serde_json::from_str(&json).unwrap();
        let m2 = Model::from_file(&back, m.sources.clone()).unwrap();
        assert_eq!(m2.with_groups(&[left]).len(), 2);
    }

    fn title_at(start: Ns) -> Title {
        Title {
            text: "Hi".into(),
            start,
            ..Default::default()
        }
    }

    #[test]
    fn titles_are_added_changed_saved_and_undone() {
        let (mut m, _) = one_video();
        assert!(m.add_title(Title::default()).is_err(), "no text");
        let id = m.add_title(title_at(2 * S)).unwrap();
        m.move_title(id, -5 * S as i64).unwrap();
        assert_eq!(m.title(id).unwrap().start, 0);
        m.move_title(id, 50 * S as i64).unwrap();
        assert_eq!(m.title(id).unwrap().start, 9 * S + S / 2);
        m.change_title(id, |t| t.duration = 0).unwrap();
        assert_eq!(m.title(id).unwrap().duration, crate::titles::MIN_TITLE);
        assert!(m.change_title(id, |_| ()).is_err(), "nothing changed");

        let json = serde_json::to_string(&m.to_file()).unwrap();
        let file: ProjectFile = serde_json::from_str(&json).unwrap();
        let mut again = Model::from_file(&file, m.sources.clone()).unwrap();
        assert_eq!(again.titles(), m.titles());
        // New ids don't clash with the ones read.
        assert_ne!(again.add_title(title_at(0)).unwrap(), id);

        m.delete_title(id).unwrap();
        assert!(m.titles().is_empty());
        m.undo();
        assert_eq!(m.titles().len(), 1);
    }

    #[test]
    fn titles_stay_with_their_video() {
        let start = |m: &Model, id| m.title(id).unwrap().start;
        let (mut m, v) = one_video();
        let id = m.add_title(title_at(6 * S)).unwrap();
        // Cutting changes nothing; closing up an earlier piece moves it.
        let right = m.split(&[], 4 * S).unwrap()[0];
        assert_eq!(start(&m, id), 6 * S);
        m.ripple_delete(&[v]).unwrap();
        assert_eq!(start(&m, id), 2 * S);
        // Moving the clip, and changing its speed.
        m.move_clips(&[right], 3 * S as i64).unwrap();
        assert_eq!(start(&m, id), 5 * S);
        m.set_speed(&[right], 2.0).unwrap();
        assert_eq!(start(&m, id), 4 * S);
        m.undo();
        assert_eq!(start(&m, id), 5 * S);
        // Moving the title itself is not undone by the rule.
        m.move_title(id, S as i64).unwrap();
        assert_eq!(start(&m, id), 6 * S);
    }

    #[test]
    fn deleting_a_range_cuts_titles_too() {
        let (mut m, _) = one_video();
        let before = m.add_title(title_at(0)).unwrap(); // 0-4
        let inside = m
            .add_title(Title {
                duration: S,
                ..title_at(4 * S)
            })
            .unwrap();
        let after = m.add_title(title_at(6 * S)).unwrap(); // 6-10
        m.delete_range(3 * S, 5 * S).unwrap();
        let span = |id| m.title(id).map(|t| (t.start / S, t.end() / S));
        assert_eq!(span(before), Some((0, 3)));
        assert_eq!(span(inside), None);
        assert_eq!(span(after), Some((4, 8)));
    }

    #[test]
    fn cover_boxes() {
        let (mut m, _) = one_video();
        let b = CoverBox {
            id: 0,
            x: 0.9,
            y: -0.5,
            w: 0.3,
            h: 0.001,
            color: 0x112233,
            round: false,
            start: 2 * S,
            end: None,
            keys: Vec::new(),
        };
        let id = m.add_box(b).unwrap();
        let got = m.cover_box(id).unwrap().clone();
        // Kept inside the picture and not too small.
        assert!((got.x - 0.7).abs() < 1e-9 && got.y == 0.0 && got.h == MIN_BOX);
        assert!(got.shows_at(9 * S, m.duration()) && !got.shows_at(S, m.duration()));
        m.update_box(CoverBox {
            color: 0xff0000,
            ..got
        })
        .unwrap();
        assert_eq!(m.cover_box(id).unwrap().color, 0xff0000);
        // Saved and opened again.
        let json = serde_json::to_string(&m.to_file()).unwrap();
        let back: ProjectFile = serde_json::from_str(&json).unwrap();
        let mut m2 = Model::from_file(&back, m.sources.clone()).unwrap();
        assert_eq!(m2.boxes(), m.boxes());
        // New ids don't clash with the box.
        let new = m2.split(&[], 4 * S).unwrap();
        assert!(!new.contains(&id));
        // Undo brings back a deleted box.
        m.delete_box(id).unwrap();
        assert!(m.boxes().is_empty());
        m.undo();
        assert_eq!(m.boxes().len(), 1);
    }

    #[test]
    fn moving_boxes() {
        let still = CoverBox {
            id: 1,
            x: 0.1,
            y: 0.1,
            w: 0.2,
            h: 0.2,
            color: 0,
            round: false,
            start: 0,
            end: None,
            keys: Vec::new(),
        };
        let r = |x: f64| Rect {
            x,
            y: 0.1,
            w: 0.2,
            h: 0.2,
        };
        let mut b = still.clone();
        // The first drag only moves it.
        b.place_at(S, r(0.2));
        assert_eq!(b.rect_at(0), r(0.2));
        assert_eq!(b.rect_at(9 * S), r(0.2));
        // A second drag at another moment: it glides between the two.
        b.place_at(3 * S, r(0.6));
        assert!((b.rect_at(2 * S).x - 0.4).abs() < 1e-9);
        assert_eq!(b.rect_at(5 * S), r(0.6));
        // Dragging again at (almost) the same moment replaces that point.
        b.place_at(3 * S + 1000, r(0.5));
        assert_eq!(b.keys.len(), 2);
        // Off from 4 s, on again from 6 s.
        b.show_from(4 * S, false);
        b.show_from(6 * S, true);
        assert!(b.visible_at(3 * S) && !b.visible_at(5 * S) && b.visible_at(7 * S));
        assert_eq!(b.rect_at(5 * S), r(0.5), "a hidden box keeps its place");
        // Stop moving: still where it is at the red line, always shown.
        b.stop_moving(2 * S);
        assert!(b.keys.is_empty() && b.visible_at(5 * S));
        assert!((b.rect_at(0).x - 0.35).abs() < 1e-6);
        // Old project files without points still read.
        let json = serde_json::to_string(&still).unwrap();
        assert!(!json.contains("keys"));
        let back: CoverBox = serde_json::from_str(&json).unwrap();
        assert_eq!(back, still);
    }

    #[test]
    fn save_and_reopen() {
        let (mut m, id) = one_video();
        m.ungroup(&[id]).unwrap();
        m.split(&[], 4 * S).unwrap();
        let file = m.to_file();
        let json = serde_json::to_string(&file).unwrap();
        let back: ProjectFile = serde_json::from_str(&json).unwrap();
        let sources = m.sources.clone();
        let m2 = Model::from_file(&back, sources.clone()).unwrap();
        assert_eq!(m2.clips(), m.clips());
        assert!(!m2.can_undo());

        // New edits after reopening get fresh ids.
        let mut m2 = m2;
        let new = m2.split(&[], 2 * S).unwrap();
        assert!(new.iter().all(|n| m.clip(*n).is_none()));

        // A file that got slightly shorter is trimmed to fit.
        let mut shorter = sources.clone();
        shorter[0].duration = 9 * S;
        let m3 = Model::from_file(&back, shorter).unwrap();
        assert_eq!(m3.duration(), 9 * S);
        // A file that is missing is an error.
        assert!(Model::from_file(&back, vec![]).is_err());
    }

    #[test]
    fn rejects_foreign_or_broken_files() {
        let (m, _) = one_video();
        let mut f = m.to_file();
        f.format = "something-else".into();
        assert!(Model::from_file(&f, m.sources.clone()).is_err());
        let mut f = m.to_file();
        let mut c = f.clips[0].clone();
        c.id = 99;
        f.clips.push(c);
        assert!(Model::from_file(&f, m.sources.clone()).is_err(), "overlap");
    }

    fn picture(name: &str) -> Source {
        Source {
            path: PathBuf::from(format!("/tmp/{name}")),
            uri: format!("file:///tmp/{name}"),
            duration: IMAGE_SOURCE_LEN,
            has_video: true,
            has_audio: false,
            video: None,
            image: true,
        }
    }

    #[test]
    fn images_show_for_five_seconds_and_can_change_length() {
        let mut m = Model::new();
        let v = m.add_source(source("a.mp4", 10, true, true));
        let img = m.add_source(picture("p.png"));
        let mp3 = m.add_source(source("b.mp3", 20, false, true));
        let pic = m.append(img).unwrap();
        m.append(v).unwrap();
        m.append(mp3).unwrap();
        assert_eq!(spans(&m, Lane::Video), vec![(0, 5), (5, 15)]);
        assert_eq!(spans(&m, Lane::Audio), vec![(5, 15)]);
        assert!(!m.clip(pic).unwrap().linked);

        // Longer: the video and its sound move right, the MP3 stays.
        m.set_image_length(pic, 8 * S).unwrap();
        assert_eq!(spans(&m, Lane::Video), vec![(0, 8), (8, 18)]);
        assert_eq!(spans(&m, Lane::Audio), vec![(8, 18)]);
        assert_eq!(spans(&m, Lane::Music), vec![(0, 20)]);
        // Shorter pulls them back.
        m.set_image_length(pic, 2 * S).unwrap();
        assert_eq!(spans(&m, Lane::Video), vec![(0, 2), (2, 12)]);
        assert!(m.set_image_length(pic, 2 * S).is_err(), "no change");
        // Videos can't be stretched.
        let vid = m
            .clips()
            .iter()
            .find(|c| c.start == 2 * S && c.lane == Lane::Video)
            .unwrap()
            .id;
        assert!(m.set_image_length(vid, 20 * S).is_err());
        // One undo per change.
        m.undo();
        assert_eq!(spans(&m, Lane::Video), vec![(0, 8), (8, 18)]);
    }

    #[test]
    fn image_can_be_cut_and_deleted_like_video() {
        let mut m = Model::new();
        let img = m.add_source(picture("p.png"));
        let pic = m.append(img).unwrap();
        let right = m.split(&[pic], 2 * S).unwrap()[0];
        m.ripple_delete(&[pic]).unwrap();
        assert_eq!(spans(&m, Lane::Video), vec![(0, 3)]);
        // The remaining piece is still a picture whose length can change.
        m.set_image_length(right, 10 * S).unwrap();
        assert_eq!(m.duration(), 10 * S);
    }

    #[test]
    fn move_clips_left_right_and_to_a_time() {
        let mut m = Model::new();
        let v = m.add_source(source("a.mp4", 4, true, true));
        let mp3 = m.add_source(source("b.mp3", 3, false, true));
        let a = m.append(v).unwrap();
        let b = m.append(v).unwrap(); // 4-8
        let song = m.append(mp3).unwrap(); // 0-3
        // Move the MP3 to start at 5 s; picture and sound don't move.
        m.move_clips(&[song], 5 * S as i64).unwrap();
        assert_eq!(spans(&m, Lane::Music), vec![(5, 8)]);
        // A linked video moves with its sound.
        m.move_clips(&[b], 2 * S as i64).unwrap();
        assert_eq!(spans(&m, Lane::Video), vec![(0, 4), (6, 10)]);
        assert_eq!(spans(&m, Lane::Audio), vec![(0, 4), (6, 10)]);
        // Into another clip: refused, nothing changes.
        assert!(m.move_clips(&[b], -3 * S as i64).is_err());
        assert_eq!(spans(&m, Lane::Video), vec![(0, 4), (6, 10)]);
        // Never before zero.
        m.move_clips(&[a], -10 * S as i64).unwrap_err(); // already at 0: "did not move"
        m.move_clips_to(&[b], 4 * S).unwrap();
        assert_eq!(spans(&m, Lane::Video), vec![(0, 4), (4, 8)]);
        // Several at once keep their spacing.
        m.move_clips(&[a, b], S as i64).unwrap();
        assert_eq!(spans(&m, Lane::Video), vec![(1, 5), (5, 9)]);
        m.move_clips(&[a, b], -5 * S as i64).unwrap();
        assert_eq!(
            spans(&m, Lane::Video),
            vec![(0, 4), (4, 8)],
            "stopped at zero"
        );
        // Detached sound moves on its own.
        let snd = m.ungroup(&[a]).unwrap()[0];
        assert!(
            m.move_clips(&[snd], S as i64 / 2).is_err(),
            "would run into b's sound"
        );
        m.move_clips(&[b], S as i64).unwrap();
        m.move_clips(&[snd], S as i64 / 2).unwrap();
        assert_eq!(m.clip(snd).unwrap().start, S / 2);
        assert_eq!(m.clip(a).unwrap().start, 0);
        assert!(m.undo());
        assert_eq!(m.clip(snd).unwrap().start, 0);
    }

    #[test]
    fn speed_up_and_slow_down_a_clip() {
        let mut m = Model::new();
        let v = m.add_source(source("a.mp4", 10, true, true));
        let mp3 = m.add_source(source("b.mp3", 20, false, true));
        let a = m.append(v).unwrap();
        m.append(v).unwrap(); // 10-20
        m.append(mp3).unwrap();
        // Twice as fast: 5 s long, the next video moves left, the MP3 stays.
        m.set_speed(&[a], 2.0).unwrap();
        assert_eq!(spans(&m, Lane::Video), vec![(0, 5), (5, 15)]);
        assert_eq!(spans(&m, Lane::Audio), vec![(0, 5), (5, 15)]);
        assert_eq!(spans(&m, Lane::Music), vec![(0, 20)]);
        assert_eq!(
            m.clip(a).unwrap().source_len(),
            10 * S,
            "still plays all 10 s of the file"
        );
        // Half speed: 20 s long.
        m.set_speed(&[a], 0.5).unwrap();
        assert_eq!(spans(&m, Lane::Video), vec![(0, 20), (20, 30)]);
        // Back to normal.
        m.set_speed(&[a], 1.0).unwrap();
        assert_eq!(spans(&m, Lane::Video), vec![(0, 10), (10, 20)]);
        assert!(m.set_speed(&[a], 1.0).is_err(), "no change");
        assert!(m.set_speed(&[a], 50.0).is_err(), "too fast");
        m.undo();
        assert_eq!(m.clip(a).unwrap().speed, 0.5);
    }

    #[test]
    fn cutting_a_sped_up_clip_keeps_the_right_frames() {
        let (mut m, id) = one_video(); // 10 s
        m.set_speed(&[id], 2.0).unwrap(); // 5 s on the timeline
        let right = m.split(&[], 2 * S).unwrap()[0];
        let r = m.clip(right).unwrap();
        // 2 s on the timeline at 2x is 4 s into the file.
        assert_eq!(
            (r.start, r.inpoint, r.duration, r.speed),
            (2 * S, 4 * S, 3 * S, 2.0)
        );
    }

    #[test]
    fn speed_of_a_marked_section() {
        let mut m = Model::new();
        let v = m.add_source(source("a.mp4", 10, true, true));
        let mp3 = m.add_source(source("b.mp3", 10, false, true));
        m.append(v).unwrap();
        m.append(mp3).unwrap();
        // 2-6 s at half speed: that section becomes 8 s long on every track.
        m.set_speed_range(2 * S, 6 * S, 0.5).unwrap();
        assert_eq!(spans(&m, Lane::Video), vec![(0, 2), (2, 10), (10, 14)]);
        assert_eq!(spans(&m, Lane::Music), vec![(0, 2), (2, 10), (10, 14)]);
        // One step to undo all of it.
        m.undo();
        assert_eq!(spans(&m, Lane::Video), vec![(0, 10)]);
    }

    #[test]
    fn old_project_files_play_at_normal_speed() {
        let json = r#"{"id":1,"source":0,"lane":"Video","linked":true,"start":0,"inpoint":0,"duration":5}"#;
        let c: Clip = serde_json::from_str(json).unwrap();
        assert_eq!(c.speed, 1.0);
    }

    #[test]
    fn fades_belong_to_the_ends_of_a_clip() {
        let (mut m, id) = one_video();
        m.set_transition(&[id], Side::Start, Some("circle"))
            .unwrap();
        m.set_transition(&[id], Side::End, Some("fade")).unwrap();
        m.set_transition_lens(&[id], 2 * S, 4 * S).unwrap();
        m.set_look(&[id], Some("bw")).unwrap();
        // Changing the kind keeps the length.
        m.set_transition(&[id], Side::Start, Some("wipe")).unwrap();
        let c = m.clip(id).unwrap();
        assert_eq!(c.enter.as_ref().unwrap().kind, "wipe");
        assert_eq!(c.transition_lens(), (2 * S, 4 * S));
        assert_eq!(
            (c.fade_at(S), c.fade_at(5 * S), c.fade_at(8 * S)),
            (0.5, 1.0, 0.5)
        );

        // They are saved with the project.
        let json = serde_json::to_string(&m.to_file()).unwrap();
        let back = Model::from_file(&serde_json::from_str(&json).unwrap(), m.sources.clone());
        assert_eq!(back.unwrap().clips(), m.clips());

        // A cut in the middle gets no fades; both pieces keep the look.
        let right = m.split(&[], 5 * S).unwrap()[0];
        let ends = |m: &Model, id| {
            let c = m.clip(id).unwrap();
            (c.enter.is_some(), c.leave.is_some())
        };
        assert_eq!(
            (ends(&m, id), ends(&m, right)),
            ((true, false), (false, true))
        );
        assert_eq!(m.clip(right).unwrap().look.as_deref(), Some("bw"));
        m.undo();

        // Removing the middle does the same; trimming an end keeps its fade.
        m.delete_range(4 * S, 5 * S).unwrap();
        let right = m.clips()[1].id;
        assert_eq!(
            (ends(&m, id), ends(&m, right)),
            ((true, false), (false, true))
        );
        m.undo();
        m.delete_range(8 * S, 10 * S).unwrap();
        assert_eq!(ends(&m, id), (true, true));
        m.delete_range(0, 5 * S).unwrap();
        assert_eq!(ends(&m, id), (true, true));
        // Too short for both now (3 s for 2 + 4): they share it.
        assert_eq!(
            m.clip(id).unwrap().transition_lens(),
            (12 * S / 10, 18 * S / 10)
        );

        // Separated sound fades too, but plainly.
        let sound = m.ungroup(&[id]).unwrap()[0];
        let c = m.clip(sound).unwrap();
        assert_eq!(c.enter.as_ref().unwrap().kind, "fade");
        assert!(c.look.is_none());
        m.set_transition(&[sound], Side::End, Some("circle"))
            .unwrap();
        assert_eq!(m.clip(sound).unwrap().leave.as_ref().unwrap().kind, "fade");
        assert!(m.set_look(&[sound], Some("bw")).is_err());
        m.set_transition(&[sound], Side::End, None).unwrap();
        assert_eq!(ends(&m, sound), (true, false));
        assert_eq!(ends(&m, id), (true, true), "the picture is left alone");
    }

    #[test]
    fn a_crop_is_kept_through_cuts_and_saving() {
        let (mut m, id) = one_video();
        let part = Rect {
            x: 0.5,
            y: 0.25,
            w: 0.5,
            h: 0.5,
        };
        m.set_crop(&[id], Some(part)).unwrap();
        let right = m.split(&[], 5 * S).unwrap()[0];
        assert_eq!(m.clip(right).unwrap().crop, Some(part));
        // Each piece can have its own.
        m.set_crop(&[right], None).unwrap();
        assert_eq!(m.clip(id).unwrap().crop, Some(part));
        assert!(m.clip(right).unwrap().crop.is_none());

        let json = serde_json::to_string(&m.to_file()).unwrap();
        let back = Model::from_file(&serde_json::from_str(&json).unwrap(), m.sources.clone());
        assert_eq!(back.unwrap().clips(), m.clips());

        // Sound has no picture to crop.
        let sound = m.ungroup(&[id]).unwrap()[0];
        assert!(m.clip(sound).unwrap().crop.is_none());
        assert!(m.set_crop(&[sound], Some(part)).is_err());
    }

    #[test]
    fn music_follows_the_talking_through_edits() {
        let mut m = Model::new();
        let v = m.add_source(source("talk.mp4", 20, true, true));
        let s = m.add_source(source("song.mp3", 60, false, true));
        let video = m.append(v).unwrap();
        let song = m.append(s).unwrap();
        assert!(m.speech_ready(), "nothing has to follow");
        // Nothing selected, or only the video: the music track.
        assert_eq!(m.music(&[]), [song]);
        assert_eq!(m.music(&[video]), [song]);
        m.set_under_speech(&[song], Some(0.25)).unwrap();
        assert!(m.set_under_speech(&[video], Some(0.25)).is_err());
        assert!(!m.speech_ready());
        assert!(m.set_speech(v, vec![(5 * SECOND, 8 * SECOND)]));
        assert!(!m.set_speech(v, vec![(5 * SECOND, 8 * SECOND)]));
        // Singing in the song itself changes nothing.
        assert!(!m.set_speech(s, vec![(0, 60 * SECOND)]));
        assert!(m.speech_ready());
        let gain = |m: &Model, secs: u64| {
            let c = m.clip(song).unwrap();
            m.music_gains(c)
                .map_or(1.0, |g| speech::at(&g, secs * SECOND))
        };
        assert_eq!([2, 6, 12].map(|t| gain(&m, t)), [1.0, 0.25, 1.0]);
        // The video moves, and the dip with it.
        m.move_clips(&[video], 5 * SECOND as i64).unwrap();
        assert_eq!([6, 11, 17].map(|t| gain(&m, t)), [1.0, 0.25, 1.0]);
        // Separated sound still counts; muted sound doesn't.
        m.ungroup(&[video]).unwrap();
        assert_eq!(gain(&m, 11), 0.25);
        let sound = m.clips().iter().find(|c| c.lane == Lane::Audio).unwrap().id;
        m.set_volumes(&[(sound, 0.0)]).unwrap();
        assert_eq!(gain(&m, 11), 1.0);
        m.undo();
        // Saved, and it works as soon as it is opened.
        let json = serde_json::to_string(&m.to_file()).unwrap();
        let file: ProjectFile = serde_json::from_str(&json).unwrap();
        let back = Model::from_file(&file, m.sources.clone()).unwrap();
        assert_eq!(gain(&back, 11), 0.25);
        assert!(back.speech_ready());
        // Off again.
        m.set_under_speech(&[song], None).unwrap();
        assert_eq!(gain(&m, 11), 1.0);
        assert!(m.to_file().speech.is_empty());
    }

    #[test]
    fn speech_mp3_goes_to_the_audio_track() {
        const S: i64 = SECOND as i64;
        let mut m = Model::new();
        let v = m.add_source(source("a.mp4", 20, true, true));
        let sp = m.add_source(source("speech.mp3", 5, false, true));
        let mu = m.add_source(source("music.mp3", 30, false, true));
        let video = m.append(v).unwrap();
        let speech = m.append(sp).unwrap(); // 0-5
        let music = m.append(mu).unwrap(); // 5-35
        // Turned on for the whole MP3 track before the speech is moved.
        m.set_under_speech(&m.music(&[]), Some(0.25)).unwrap();
        // The video's own sound is in the way: says so, nothing changes.
        let err = m.place_clips(&[speech], 0, Some(Lane::Audio)).unwrap_err();
        assert!(err.contains("video's own sound"), "{err}");
        assert_eq!(m.clip(speech).unwrap().lane, Lane::Music);
        // A video can't go there, on its own or along with sound.
        assert!(!m.can_change_track(&[video, speech]) && !m.can_change_track(&[]));
        assert!(m.place_clips(&[video], 0, Some(Lane::Audio)).is_err());
        // Without that sound there is room, also when it moves in time.
        let sound = m.ungroup(&[video]).unwrap();
        let err = m.place_clips(&[speech], 0, Some(Lane::Audio)).unwrap_err();
        assert!(err.contains("in the way"), "{err}");
        m.delete(&sound).unwrap();
        m.place_clips(&[speech], 3 * S, Some(Lane::Audio)).unwrap();
        assert_eq!(spans(&m, Lane::Audio), [(3, 8)]);
        assert_eq!(spans(&m, Lane::Music), [(5, 35)]);
        // It is the speech now, and the music follows it, even when the
        // speech is what's selected.
        m.move_clips(&[music], -5 * S).unwrap();
        assert_eq!(m.music(&[speech]), [music]);
        m.set_speech(sp, vec![(0, 5 * SECOND)]);
        let gains = m.music_gains(m.clip(music).unwrap()).unwrap();
        assert_eq!(speech::at(&gains, 5 * SECOND), 0.25);
        // Saved and opened again; back down only where there is room.
        let back = Model::from_file(&m.to_file(), m.sources.clone()).unwrap();
        assert_eq!(back.clips(), m.clips());
        assert!(m.place_clips(&[speech], 0, Some(Lane::Music)).is_err());
        m.place_clips(&[speech], 30 * S, Some(Lane::Music)).unwrap();
        assert_eq!(spans(&m, Lane::Music), [(0, 30), (33, 38)]);
        // Dropping it on the track it is on is not a change.
        assert!(m.place_clips(&[speech], 0, Some(Lane::Music)).is_err());
        m.undo();
        assert_eq!(m.clip(speech).unwrap().lane, Lane::Audio);
    }

    /// Freezes at `t` for 3 s, without looking in the file.
    fn freeze(m: &mut Model, t: Ns) -> u64 {
        let (id, picture) = m.freeze_at(t).unwrap();
        m.freeze_frame(id, t, picture, FREEZE_DEFAULT).unwrap()
    }

    #[test]
    fn freeze_frame_goes_between_the_two_halves() {
        let (mut m, v) = one_video(); // 10 s, linked
        let song = m.add_source(source("song.mp3", 20, false, true));
        m.append(song).unwrap();
        let f = freeze(&mut m, 4 * SECOND);
        let s = |a: u64, b: u64| (a, b);
        assert_eq!(spans(&m, Lane::Video), [s(0, 4), s(4, 7), s(7, 13)]);
        // No sound during the freeze; the music plays on.
        assert_eq!(spans(&m, Lane::Audio), [s(0, 4), s(7, 13)]);
        assert_eq!(spans(&m, Lane::Music), [s(0, 20)]);
        let c = m.clip(f).unwrap();
        assert_eq!(c.freeze, Some(4 * SECOND));
        assert!(m.is_still(c) && !m.has_sound(f));
        assert_eq!(m.clips().last().unwrap().inpoint, 4 * SECOND);
        // It stands still already, and has no speed.
        assert!(m.freeze_at(5 * SECOND).is_err());
        assert!(m.set_speed(&[f], 2.0).is_err());
        // Longer and shorter, like a picture.
        m.set_image_length(f, 5 * SECOND).unwrap();
        assert_eq!(spans(&m, Lane::Video)[2], s(9, 15));
        m.set_image_length(f, 2 * SECOND).unwrap();
        assert_eq!(spans(&m, Lane::Video)[2], s(6, 12));
        // Both halves of a cut one hold the same picture.
        m.split(&[f], 5 * SECOND).unwrap();
        assert_eq!(
            m.clips()
                .iter()
                .filter(|c| c.freeze == Some(4 * SECOND))
                .count(),
            2
        );
        // Saved and opened again.
        let text = serde_json::to_string(&m.to_file()).unwrap();
        let file: ProjectFile = serde_json::from_str(&text).unwrap();
        let again = Model::from_file(&file, m.sources.clone()).unwrap();
        assert_eq!(again.clips(), m.clips());
        // One undo each.
        for _ in 0..4 {
            m.undo();
        }
        assert_eq!(spans(&m, Lane::Video), [s(0, 10)]);
        assert_eq!(m.clip(v).unwrap().duration, 10 * SECOND);
    }

    #[test]
    fn freeze_frame_at_the_ends_of_a_clip() {
        let (mut m, v) = one_video();
        m.set_transition(&[v], Side::Start, Some("fade")).unwrap();
        m.set_transition(&[v], Side::End, Some("fade")).unwrap();
        // The red line at the very end holds the last picture, and the fade
        // moves to the new end.
        let f = freeze(&mut m, 10 * SECOND);
        let c = m.clip(f).unwrap();
        assert_eq!((c.start, c.end()), (10 * SECOND, 13 * SECOND));
        assert!(c.freeze.unwrap() < 10 * SECOND);
        assert!(c.leave.is_some() && c.enter.is_none());
        assert!(m.clip(v).unwrap().leave.is_none());
        let f = freeze(&mut m, 0);
        let c = m.clip(f).unwrap();
        assert_eq!((c.start, c.end(), c.freeze), (0, 3 * SECOND, Some(0)));
        assert!(c.enter.is_some() && m.clip(v).unwrap().enter.is_none());
        assert_eq!(m.clip(v).unwrap().start, 3 * SECOND);
        // After the end, where only music plays: the end as well.
        m.undo();
        m.undo();
        let f = freeze(&mut m, 60 * SECOND);
        assert_eq!(m.clip(f).unwrap().start, 10 * SECOND);
        // Nothing to freeze.
        assert!(m.freeze_at(60 * SECOND).is_err(), "already still");
        assert!(Model::new().freeze_at(0).is_err());
    }

    #[test]
    fn separated_sound_stops_for_a_freeze_but_speech_goes_on() {
        let (mut m, v) = one_video();
        m.ungroup(&[v]).unwrap();
        freeze(&mut m, 4 * SECOND);
        let s = |a: u64, b: u64| (a, b);
        assert_eq!(spans(&m, Lane::Audio), [s(0, 4), s(7, 13)]);

        let (mut m, v) = one_video();
        let sound = m.ungroup(&[v]).unwrap();
        m.delete(&sound).unwrap();
        let speech = m.add_source(source("speech.mp3", 8, false, true));
        let speech = m.append(speech).unwrap();
        m.place_clips(&[speech], 0, Some(Lane::Audio)).unwrap();
        freeze(&mut m, 4 * SECOND);
        assert_eq!(spans(&m, Lane::Audio), [s(0, 8)]);
    }

    #[test]
    fn titles_and_boxes_keep_their_place_around_a_freeze() {
        let (mut m, _) = one_video();
        let before = m.add_title(title_at(2 * SECOND)).unwrap();
        let there = m.add_title(title_at(4 * SECOND)).unwrap();
        let after = m.add_title(title_at(6 * SECOND)).unwrap();
        // A box that moves from left to right during the first 8 seconds.
        let key = |t: u64, x: f64| BoxKey {
            t: t * SECOND,
            x,
            y: 0.0,
            w: 0.1,
            h: 0.1,
            visible: true,
        };
        let b = m
            .add_box(CoverBox {
                id: 0,
                x: 0.0,
                y: 0.0,
                w: 0.1,
                h: 0.1,
                color: 0,
                round: false,
                start: 0,
                end: Some(8 * SECOND),
                keys: vec![key(0, 0.0), key(8, 0.8)],
            })
            .unwrap();
        let old = m.cover_box(b).unwrap().clone();
        let f = freeze(&mut m, 4 * SECOND);
        let start = |m: &Model, id| m.title(id).unwrap().start;
        assert_eq!(start(&m, before), 2 * SECOND);
        assert_eq!(start(&m, there), 4 * SECOND, "over the frozen picture");
        assert_eq!(start(&m, after), 9 * SECOND);
        // The box waits with the picture, also when that gets longer.
        let check = |m: &Model, hold: Ns| {
            let b = m.cover_box(b).unwrap();
            let x = |t: Ns| b.rect_at(t).x;
            for i in 0..80 {
                let t = i * SECOND / 10;
                let now = if t <= 4 * SECOND { t } else { t + hold };
                assert!((x(now) - old.rect_at(t).x).abs() < 1e-3, "{t}");
            }
            assert!((x(4 * SECOND + hold / 2) - 0.4).abs() < 1e-6);
            assert_eq!(b.end, Some(8 * SECOND + hold));
        };
        check(&m, 3 * SECOND);
        m.set_image_length(f, 6 * SECOND).unwrap();
        check(&m, 6 * SECOND);
        m.set_image_length(f, SECOND).unwrap();
        check(&m, SECOND);
        // Taking the freeze away puts the box back too.
        m.ripple_delete(&[f]).unwrap();
        check(&m, 0);
    }

    #[test]
    fn one_fade_changes_length_on_its_own() {
        let (mut m, id) = one_video(); // 10 s
        assert!(m.set_transition_len(id, Side::Start, S).is_err());
        m.set_transition(&[id], Side::Start, Some("fade")).unwrap();
        m.set_transition(&[id], Side::End, Some("fade")).unwrap();
        m.set_transition_len(id, Side::Start, 3 * S).unwrap();
        let c = m.clip(id).unwrap();
        assert_eq!(c.transition_lens(), (3 * S, S));
        assert_eq!(c.max_transition_len(Side::Start), 9 * S);
        assert_eq!(c.max_transition_len(Side::End), 7 * S);
        m.undo();
        assert_eq!(m.clip(id).unwrap().transition_lens(), (S, S));
    }
}
