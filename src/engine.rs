//! GStreamer side: reads media files and turns the `Model` into a GES timeline
//! that the preview pipeline plays.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ges::prelude::*;

use crate::crop::Shapes;
use crate::effects::{Frame, Painter, Transition};
use crate::model::{
    BoxKey, Clip, CoverBox, IMAGE_SOURCE_LEN, Lane, Model, Ns, Rect, SECOND, Source, VideoFormat,
};
use crate::speech::{self, Gains};
use crate::titles::{self, Title};
use crate::track::{Lost, Picture, Tracker};
use crate::volume::{BLOCKS_PER_SECOND, Waveform};

pub struct Engine {
    timeline: ges::Timeline,
    layers: HashMap<Lane, ges::Layer>,
    assets: HashMap<String, ges::UriClipAsset>,
    /// Picture size and rate the timeline is set to.
    format: Option<VideoFormat>,
    /// The GES clip made for each model clip, and what it was made from.
    placed: HashMap<u64, (Placed, ges::Clip)>,
    /// The volume curves of clips that have one.
    curves: HashMap<u64, SoundCurve>,
    /// Cover boxes: one layer each, above the video, and what they show.
    box_layers: Vec<ges::Layer>,
    box_clips: Vec<(ges::Layer, ges::Clip)>,
    boxes_shown: Option<(Vec<CoverBox>, Ns, Option<VideoFormat>)>,
    /// Titles: one layer each, above the boxes, and what each one shows.
    title_layers: Vec<ges::Layer>,
    title_clips: HashMap<u64, TitleClip>,
}

/// A clip's volume over time, in a form that can change while it is in place:
/// music that follows the talking changes whenever another clip moves.
struct SoundCurve {
    control: gst_controller::InterpolationControlSource,
    /// Where the clip starts in its file, as placed.
    inpoint: Ns,
    points: Gains,
}

impl SoundCurve {
    /// The times are places in the sound file, so they follow the clip's speed.
    fn set(&mut self, clip: &Clip, points: Gains) {
        use gst_controller::prelude::*;
        if self.points == points {
            return;
        }
        self.control.unset_all();
        for &(t, volume) in &points {
            let at = self.inpoint + clip.source_offset(t);
            self.control.set(gst::ClockTime::from_nseconds(at), volume);
        }
        self.points = points;
    }
}

struct TitleClip {
    /// The title as it is drawn: its start set to 0, its length as shown.
    title: Title,
    format: VideoFormat,
    layer: ges::Layer,
    clip: ges::Clip,
}

/// Everything about a model clip except where it starts. While these stay
/// the same, a clip that moves is only moved, not rebuilt: rebuilding clips
/// many times a second (holding down a nudge key) crashed GStreamer.
#[derive(Clone, PartialEq)]
struct Placed {
    source: usize,
    lane: Lane,
    linked: bool,
    inpoint: Ns,
    duration: Ns,
    speed: u64,
    volume: u64,
    enter: Option<Transition>,
    leave: Option<Transition>,
    look: Option<String>,
    crop: Option<Rect>,
    freeze: Option<Ns>,
    /// Goes down under speech somewhere. (Where, is in its `SoundCurve`.)
    dips: bool,
}

impl Placed {
    fn of(model: &Model, c: &Clip) -> Self {
        Placed {
            source: c.source,
            lane: c.lane,
            linked: c.linked,
            inpoint: c.inpoint,
            duration: c.duration,
            speed: c.speed.to_bits(),
            volume: c.volume.to_bits(),
            enter: c.enter.clone(),
            leave: c.leave.clone(),
            look: c.look.clone(),
            crop: c.crop,
            freeze: c.freeze,
            dips: model.music_gains(c).is_some(),
        }
    }
}

impl Engine {
    /// `gst::init()` and `ges::init()` must have run.
    pub fn new() -> Self {
        let timeline = ges::Timeline::new_audio_video();
        let layers = Lane::ALL
            .iter()
            .map(|&lane| (lane, timeline.append_layer()))
            .collect();
        Engine {
            timeline,
            layers,
            assets: HashMap::new(),
            format: None,
            placed: HashMap::new(),
            curves: HashMap::new(),
            box_layers: Vec::new(),
            box_clips: Vec::new(),
            boxes_shown: None,
            title_layers: Vec::new(),
            title_clips: HashMap::new(),
        }
    }

    /// Picture size of the edit, once there is something to show.
    pub fn format(&self) -> Option<VideoFormat> {
        self.format
    }

    pub fn timeline(&self) -> &ges::Timeline {
        &self.timeline
    }

    /// Reads a media file's length and which streams it has.
    pub fn probe(&mut self, path: &Path) -> Result<Source, String> {
        let path = path
            .canonicalize()
            .map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
        let uri = gst::glib::filename_to_uri(&path, None)
            .map_err(|e| format!("Cannot open {}: {e}", path.display()))?
            .to_string();
        let asset = ges::UriClipAsset::request_sync(&uri)
            .map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
        let image = asset.is_image();
        let formats = asset.supported_formats();
        let video = asset.info().video_streams().first().map(|v| {
            let rate = v.framerate();
            let (fps_n, fps_d) = if rate.numer() > 0 && rate.denom() > 0 {
                (rate.numer(), rate.denom())
            } else {
                (30, 1)
            };
            // The size as it is seen: phones store upright videos on their
            // side, with a note to turn them.
            let (width, height) = if on_its_side(v) {
                (v.height(), v.width())
            } else {
                (v.width(), v.height())
            };
            VideoFormat {
                width,
                height,
                fps_n,
                fps_d,
            }
        });
        let source = Source {
            video,
            has_video: formats.contains(ges::TrackType::VIDEO),
            has_audio: formats.contains(ges::TrackType::AUDIO),
            duration: if image {
                IMAGE_SOURCE_LEN
            } else {
                asset
                    .duration()
                    .map(|d| d.nseconds())
                    .filter(|&d| d > 0)
                    .ok_or_else(|| format!("{} has no length.", path.display()))?
            },
            image,
            path,
            uri: uri.clone(),
        };
        if !source.has_video && !source.has_audio {
            return Err(format!("{} has no video or audio.", source.path.display()));
        }
        self.assets.insert(uri, asset);
        Ok(source)
    }

    /// Updates the GES timeline so it matches `model`. Clips that only moved
    /// are moved; changed clips are rebuilt.
    pub fn sync(&mut self, model: &Model) -> Result<(), String> {
        let result = self
            .update(model)
            .and_then(|_| self.update_boxes(model))
            .and_then(|_| self.update_titles(model));
        self.timeline.commit_sync();
        result
    }

    fn update(&mut self, model: &Model) -> Result<(), String> {
        // Before adding clips, so they are sized to fill the picture. A new
        // size means every clip is rebuilt.
        if self.set_video_format(model) {
            self.remove_all();
        }
        // Take away clips that are gone or changed.
        let wanted: HashMap<u64, Placed> = model
            .clips()
            .iter()
            .map(|c| (c.id, Placed::of(model, c)))
            .collect();
        let stale: Vec<u64> = self
            .placed
            .iter()
            .filter(|(id, (p, _))| wanted.get(id) != Some(p))
            .map(|(&id, _)| id)
            .collect();
        for id in stale {
            if let Some((p, clip)) = self.placed.remove(&id) {
                let _ = self.layers[&p.lane].remove_clip(&clip);
            }
        }
        // Move the ones that moved: leftward moves from the left, rightward
        // moves from the right, so they don't pass over each other.
        let mut moves: Vec<(i64, Ns, u64)> = model
            .clips()
            .iter()
            .filter_map(|c| {
                let (_, g) = self.placed.get(&c.id)?;
                let now = g.start().nseconds();
                (now != c.start).then(|| (c.start as i64 - now as i64, c.start, c.id))
            })
            .collect();
        moves.sort_by_key(|&(delta, start, _)| {
            if delta < 0 {
                (0, start as i64)
            } else {
                (1, -(start as i64))
            }
        });
        for (_, start, id) in moves {
            let moved = self.placed[&id]
                .1
                .set_start(gst::ClockTime::from_nseconds(start));
            if !moved && let Some((p, clip)) = self.placed.remove(&id) {
                // GES refused: rebuild it below instead.
                let _ = self.layers[&p.lane].remove_clip(&clip);
            }
        }
        // Add the new and changed ones.
        self.curves.retain(|id, _| self.placed.contains_key(id));
        for clip in model.clips() {
            if self.placed.contains_key(&clip.id) {
                if let Some(curve) = self.curves.get_mut(&clip.id) {
                    let gains = model.music_gains(clip);
                    curve.set(clip, speech::volume_curve(clip, gains.as_ref()));
                }
                continue;
            }
            let ges_clip = self.place(model, clip)?;
            self.placed
                .insert(clip.id, (Placed::of(model, clip), ges_clip));
        }
        Ok(())
    }

    /// Draws the cover boxes: a solid-colour picture for each, on its own
    /// layer above the video (boxes may overlap each other).
    fn update_boxes(&mut self, model: &Model) -> Result<(), String> {
        let duration = model.duration();
        let shown = Some((model.boxes().to_vec(), duration, self.format));
        if shown == self.boxes_shown {
            return Ok(());
        }
        self.boxes_shown = shown;
        for (layer, clip) in self.box_clips.drain(..) {
            let _ = layer.remove_clip(&clip);
        }
        let Some(f) = self.format else {
            return Ok(());
        };
        let (fw, fh) = ((f.width.max(2) & !1) as f64, (f.height.max(2) & !1) as f64);
        let asset = ges::Asset::request::<ges::TestClip>(None).map_err(|e| e.to_string())?;
        for (i, b) in model.boxes().iter().enumerate() {
            let end = b.end_in(duration);
            if end <= b.start {
                continue;
            }
            if self.box_layers.len() <= i {
                // Above every other layer: priority 0 is on top.
                let layer = self.timeline.append_layer();
                let _ = self.timeline.move_layer(&layer, 0);
                self.box_layers.push(layer);
                // Titles stay above the boxes.
                for layer in &self.title_layers {
                    let _ = self.timeline.move_layer(layer, 0);
                }
            }
            let layer = self.box_layers[i].clone();
            // A moving box is there from the beginning, unseen until its start.
            // When a clip begins, GStreamer 1.28 shows the frame before once
            // more, and the box would be ahead of the thing it hides.
            let from = if b.keys.is_empty() { b.start } else { 0 };
            let clip = layer
                .add_asset_full(
                    &asset,
                    Some(gst::ClockTime::from_nseconds(from)),
                    Some(gst::ClockTime::ZERO),
                    Some(gst::ClockTime::from_nseconds(end - from)),
                    ges::TrackType::VIDEO,
                )
                .map_err(|e| format!("Cannot draw a box: {e}"))?;
            let test = clip
                .downcast_ref::<ges::TestClip>()
                .ok_or("Cannot draw a box")?;
            test.set_vpattern(ges::VideoTestPattern::SolidColor);
            clip.set_child_property("foreground-color", (0xff00_0000u32 | b.color).to_value())
                .map_err(|e| format!("Cannot colour a box: {e}"))?;
            let px = |v: f64, full: f64| (v * full).round() as i32;
            let r = b.rect_at(b.start);
            for (name, value) in [
                ("posx", px(r.x, fw)),
                ("posy", px(r.y, fh)),
                ("width", px(r.w, fw).max(2)),
                ("height", px(r.h, fh).max(2)),
            ] {
                clip.set_child_property(name, value.to_value())
                    .map_err(|e| format!("Cannot place a box: {e}"))?;
            }
            if b.round {
                round_off(&clip, b.color)?;
            }
            if !b.keys.is_empty() {
                animate_box(&clip, b, end, fw, fh)?;
            }
            self.box_clips.push((layer, clip));
        }
        Ok(())
    }

    /// Draws the titles: each is a see-through picture on its own layer above
    /// everything else, with the text painted on every frame. A title that
    /// only moved in time is only moved.
    fn update_titles(&mut self, model: &Model) -> Result<(), String> {
        let end = model.duration();
        // What should show: (title, its length within the edit).
        let wanted: Vec<(&Title, Ns)> = match self.format {
            Some(_) => model
                .titles()
                .iter()
                .filter(|t| t.start < end)
                .map(|t| (t, t.end().min(end) - t.start))
                .collect(),
            None => Vec::new(),
        };
        // A title cut short by the end of the video still leaves nicely.
        let drawn = |t: &Title, len: Ns| Title {
            start: 0,
            duration: len,
            ..t.clone()
        };
        let format = self.format;
        self.title_clips.retain(|id, c| {
            let keep = wanted.iter().any(|&(t, len)| {
                t.id == *id && Some(c.format) == format && drawn(t, len) == c.title
            });
            if !keep {
                let _ = c.layer.remove_clip(&c.clip);
            }
            keep
        });
        let Some(format) = format else {
            return Ok(());
        };
        for (title, len) in wanted {
            let start = gst::ClockTime::from_nseconds(title.start);
            if let Some(c) = self.title_clips.get(&title.id) {
                if c.clip.start() == start || c.clip.set_start(start) {
                    continue;
                }
                let _ = c.layer.remove_clip(&c.clip);
                self.title_clips.remove(&title.id);
            }
            // A layer no other title uses: titles may overlap in time.
            let used = |l: &ges::Layer| self.title_clips.values().any(|c| c.layer == *l);
            let layer = match self.title_layers.iter().find(|l| !used(l)) {
                Some(l) => l.clone(),
                None => {
                    let layer = self.timeline.append_layer();
                    let _ = self.timeline.move_layer(&layer, 0);
                    self.title_layers.push(layer.clone());
                    layer
                }
            };
            let title_drawn = drawn(title, len);
            let clip = place_title(&layer, &title_drawn, title.start, format)?;
            self.title_clips.insert(
                title.id,
                TitleClip {
                    title: title_drawn,
                    format,
                    layer,
                    clip,
                },
            );
        }
        Ok(())
    }

    fn remove_all(&mut self) {
        for (_, (p, clip)) in self.placed.drain() {
            let _ = self.layers[&p.lane].remove_clip(&clip);
        }
    }

    /// Makes the GES clip for one model clip.
    fn place(&mut self, model: &Model, clip: &crate::model::Clip) -> Result<ges::Clip, String> {
        {
            let source = &model.sources[clip.source];
            let asset = match self.assets.get(&source.uri) {
                Some(a) => a.clone(),
                None => {
                    let a = ges::UriClipAsset::request_sync(&source.uri)
                        .map_err(|e| format!("Cannot read {}: {e}", source.path.display()))?;
                    self.assets.insert(source.uri.clone(), a.clone());
                    a
                }
            };
            let tracks = match (clip.lane, clip.linked) {
                (Lane::Video, true) => ges::TrackType::VIDEO | ges::TrackType::AUDIO,
                (Lane::Video, false) => ges::TrackType::VIDEO,
                (Lane::Audio | Lane::Music, _) => ges::TrackType::AUDIO,
            };
            // A picture always starts at its (only) frame.
            let mut inpoint = if source.image { 0 } else { clip.inpoint };
            let mut speed = clip.speed;
            // A freeze frame is a moment of the video, slowed down until it
            // lasts as long as the clip.
            if let Some(at) = clip.freeze {
                inpoint = at.min(source.duration.saturating_sub(MOMENT));
                speed = MOMENT as f64 / clip.duration.max(MOMENT) as f64;
            }
            let source_len = (clip.duration as f64 * speed).round() as Ns;
            let sped = !source.image && (speed - 1.0).abs() > 1e-6;
            // A sped-up piece that runs to the end of the file can come out a
            // hair longer than the file, by rounding (the sound's speed has
            // only 7 digits), and GES then refuses it. Starting that much
            // earlier makes it fit.
            let hair = source_len / 10_000_000 + 10;
            if sped {
                let latest = source.duration.saturating_sub(source_len + hair);
                if inpoint.saturating_sub(latest) <= 2 * hair {
                    inpoint = inpoint.min(latest);
                }
            }
            // With a speed change the clip is first placed with the length of
            // file it plays, then the speed effect is added and the timeline
            // length set (GES checks the file is long enough at each step).
            let place_len = if sped {
                source_len.min(source.duration.saturating_sub(inpoint))
            } else {
                clip.duration
            };
            let ges_clip = self.layers[&clip.lane]
                .add_asset_full(
                    &asset,
                    Some(gst::ClockTime::from_nseconds(clip.start)),
                    Some(gst::ClockTime::from_nseconds(inpoint)),
                    Some(gst::ClockTime::from_nseconds(place_len)),
                    tracks,
                )
                .map_err(|e| format!("Cannot place {}: {e}", source.file_name()))?;
            if (clip.volume - 1.0).abs() > 1e-6 && tracks.contains(ges::TrackType::AUDIO) {
                for child in ges_clip.children(false) {
                    let is_sound = child
                        .downcast_ref::<ges::TrackElement>()
                        .and_then(|t| t.track())
                        .is_some_and(|t| t.track_type() == ges::TrackType::AUDIO);
                    if is_sound && child.is::<ges::AudioSource>() {
                        child
                            .set_child_property("volume", clip.volume.to_value())
                            .map_err(|e| format!("Cannot change the volume: {e}"))?;
                    }
                }
            }
            let painter = Painter::of(clip).filter(|_| tracks.contains(ges::TrackType::VIDEO));
            // Fades and looks are painted on the clip's own frames, before
            // any speed change (see `paint_effects`).
            let mut picture = Vec::new();
            // Zoom and crop comes first, so transitions and looks are painted
            // on the part that shows.
            let crop = clip
                .crop
                .filter(|_| tracks.contains(ges::TrackType::VIDEO))
                .zip(self.format);
            if crop.is_some() {
                picture.push(CROP.to_string());
            }
            let frozen = clip.freeze.is_some();
            if painter.is_some() && !frozen {
                picture.push(PAINT.to_string());
            }
            if sped && tracks.contains(ges::TrackType::VIDEO) {
                // videorate counts from the start of what it is given, so a
                // section from the middle of a file froze, then jumped
                // ahead. "single-segment" makes everything start at 0.
                picture.push(format!(
                    "identity name=whole single-segment=true ! videorate name=rate rate={speed}"
                ));
            }
            // A freeze frame has only one frame of its own: its transitions
            // are painted on the repeats.
            if painter.is_some() && frozen {
                picture.push(PAINT.to_string());
            }
            if !picture.is_empty() {
                let effect = ges::Effect::new(&picture.join(" ! ")).map_err(|e| e.to_string())?;
                ges_clip
                    .add(&effect)
                    .map_err(|e| format!("Cannot add an effect to {}: {e}", source.file_name()))?;
                if sped {
                    hold_last_picture(&effect, speed)?;
                }
                if let Some((frame, format)) = crop {
                    crop_picture(&effect, &ges_clip, frame, format)?;
                }
                if let Some(painter) = painter {
                    paint_effects(&effect, painter, if sped { speed } else { 1.0 }, frozen)?;
                }
            }
            if sped {
                let mut effects = Vec::new();
                if tracks.contains(ges::TrackType::AUDIO) {
                    // "tempo" changes speed but keeps voices at their normal pitch.
                    effects.push(format!("pitch tempo={speed}"));
                }
                for desc in effects {
                    let effect = ges::Effect::new(&desc).map_err(|e| e.to_string())?;
                    ges_clip.add(&effect).map_err(|e| {
                        format!("Cannot change speed of {}: {e}", source.file_name())
                    })?;
                }
                // (A whole file has no earlier: it ends a hair sooner instead.)
                let fits = [0, hair, 2 * hair].into_iter().any(|less| {
                    ges_clip.set_duration(gst::ClockTime::from_nseconds(
                        clip.duration.saturating_sub(less),
                    ))
                });
                if !fits {
                    let _ = self.layers[&clip.lane].remove_clip(&ges_clip);
                    return Err(format!(
                        "Cannot change the speed of {}. Is gstreamer1.0-plugins-bad installed?",
                        source.file_name()
                    ));
                }
            }
            // Last: GES rewrites the curve when the clip's length changes.
            let gains = model.music_gains(clip);
            if (clip.enter.is_some() || clip.leave.is_some() || gains.is_some())
                && tracks.contains(ges::TrackType::AUDIO)
            {
                for child in ges_clip.children(false) {
                    if child.is::<ges::AudioSource>() {
                        let mut curve = SoundCurve {
                            control: sound_control(&child)?,
                            inpoint,
                            points: Vec::new(),
                        };
                        curve.set(clip, speech::volume_curve(clip, gains.as_ref()));
                        self.curves.insert(clip.id, curve);
                    }
                }
            }
            Ok(ges_clip.upcast())
        }
    }

    /// The finished video uses the size and frame rate of the first video clip.
    /// Returns true when the size changed.
    fn set_video_format(&mut self, model: &Model) -> bool {
        let is_movie = |s: &&Source| s.video.is_some() && !s.image;
        let first_movie = model
            .clips()
            .iter()
            .filter(|c| c.lane == Lane::Video)
            .map(|c| &model.sources[c.source])
            .find(is_movie)
            .or_else(|| model.sources.iter().find(is_movie))
            .and_then(|s| s.video);
        // Only pictures: use the first one's shape, no bigger than 1920x1080, 30 frames a second.
        let format = first_movie.or_else(|| {
            model.sources.iter().find_map(|s| s.video).map(|f| {
                let scale = (1920.0 / f.width.max(1) as f64)
                    .min(1080.0 / f.height.max(1) as f64)
                    .min(1.0);
                VideoFormat {
                    width: (f.width as f64 * scale).round() as u32,
                    height: (f.height as f64 * scale).round() as u32,
                    fps_n: 30,
                    fps_d: 1,
                }
            })
        });
        if format == self.format {
            return false;
        }
        self.format = format;
        let Some(f) = format else { return true };
        // H.264 needs even sizes.
        let caps = gst::Caps::builder("video/x-raw")
            .field("width", even_size(f).0)
            .field("height", even_size(f).1)
            .field("framerate", gst::Fraction::new(f.fps_n, f.fps_d))
            .build();
        for track in self.timeline.tracks() {
            if track.track_type() == ges::TrackType::VIDEO {
                track.set_restriction_caps(&caps);
            }
        }
        true
    }
}

/// Encoders tried in order for the exported MP4.
const H264_ENCODERS: &[&str] = &["x264enc", "openh264enc", "vah264enc", "vaapih264enc"];
const AAC_ENCODERS: &[&str] = &["fdkaacenc", "avenc_aac", "voaacenc", "faac"];

/// How many blocks of near silence an AAC encoder puts before the real sound,
/// to the nearest whole block (1024 samples, about 1/45 second). Nothing in
/// the MP4 tells players to skip them, so all the sound would come late.
fn aac_lead_in(encoder: &str) -> u32 {
    match encoder {
        "fdkaacenc" | "voaacenc" => 2,
        _ => 1,
    }
}

/// Leaves out an AAC encoder's lead-in, and moves the rest earlier by as much,
/// so that the sound in the MP4 is in step with the picture.
fn trim_lead_in(encoder: &gst::Element, blocks: u32) {
    let Some(pad) = encoder.static_pad("src") else {
        return;
    };
    // Blocks left out so far, and the time they took.
    let trimmed = Mutex::new((0, gst::ClockTime::ZERO));
    pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        let Some(buffer) = info.buffer_mut() else {
            return gst::PadProbeReturn::Ok;
        };
        let mut trimmed = trimmed.lock().unwrap();
        if trimmed.0 < blocks {
            trimmed.0 += 1;
            trimmed.1 += buffer.duration().unwrap_or_default();
            return gst::PadProbeReturn::Drop;
        }
        let earlier = |t: Option<gst::ClockTime>| t.map(|t| t.saturating_sub(trimmed.1));
        let (pts, dts) = (earlier(buffer.pts()), earlier(buffer.dts()));
        let buffer = buffer.make_mut();
        buffer.set_pts(pts);
        buffer.set_dts(dts);
        gst::PadProbeReturn::Ok
    });
}

/// The first encoder from `names` that is installed. Its rank is raised if
/// needed, because the MP4 writer skips encoders ranked "none" (like avenc_aac).
fn first_available(names: &[&'static str]) -> Option<&'static str> {
    names.iter().copied().find(|n| {
        let Some(factory) = gst::ElementFactory::find(n) else {
            return false;
        };
        if factory.rank() < gst::Rank::MARGINAL {
            factory.set_rank(gst::Rank::MARGINAL);
        }
        true
    })
}

/// A running export. Watch `pipeline()`'s bus for the end (EOS) or an error.
pub struct Export {
    pipeline: ges::Pipeline,
    _engine: Engine,
    duration: Ns,
}

impl Export {
    /// Starts writing `model` to `out` as an MP4 (H.264 video, AAC sound).
    pub fn start(model: &Model, out: &Path) -> Result<Export, String> {
        if model.is_empty() {
            return Err("There is nothing to export.".into());
        }
        if !model.speech_ready() {
            return Err(
                "The editor is still reading the sound to find where someone talks, so it can \
                 lower the music there. Try again in a moment."
                    .into(),
            );
        }
        let video_enc = first_available(H264_ENCODERS).ok_or(
            "No H.264 video encoder is installed. Install the package gstreamer1.0-plugins-ugly.",
        )?;
        let audio_enc = first_available(AAC_ENCODERS)
            .ok_or("No AAC audio encoder is installed. Install the package gstreamer1.0-libav.")?;

        let mut engine = Engine::new();
        engine.sync(model)?;

        let container = gst_pbutils::EncodingContainerProfile::builder(
            &gst::Caps::builder("video/quicktime")
                .field("variant", "iso")
                .build(),
        )
        .name("mp4")
        .add_profile(
            gst_pbutils::EncodingVideoProfile::builder(&gst::Caps::builder("video/x-h264").build())
                .preset_name(video_enc)
                .presence(0)
                // Colours as 4:2:0, the only kind that plays everywhere.
                // Titles and cover boxes would make it 4:4:4 otherwise.
                .restriction(
                    &gst::Caps::builder("video/x-raw")
                        .field("format", gst::List::new(["I420", "NV12", "YV12"]))
                        .build(),
                )
                .build(),
        )
        .add_profile(
            gst_pbutils::EncodingAudioProfile::builder(
                &gst::Caps::builder("audio/mpeg")
                    .field("mpegversion", 4i32)
                    .build(),
            )
            .preset_name(audio_enc)
            .presence(0)
            .build(),
        )
        .build();

        let uri = gst::glib::filename_to_uri(out, None)
            .map_err(|e| format!("Cannot write {}: {e}", out.display()))?;
        let pipeline = ges::Pipeline::new();
        pipeline
            .set_timeline(engine.timeline())
            .map_err(|e| e.to_string())?;
        pipeline
            .set_render_settings(&uri, &container)
            .map_err(|e| e.to_string())?;
        pipeline
            .set_mode(ges::PipelineFlags::RENDER)
            .map_err(|e| e.to_string())?;

        // The encoders are there already, since set_render_settings.
        for element in pipeline.iterate_recurse().into_iter().flatten() {
            let Some(name) = element.factory().map(|f| f.name()) else {
                continue;
            };
            if name == "x264enc" {
                // Steady quality at a sensible speed and file size.
                element.set_property_from_str("pass", "qual");
                element.set_property("quantizer", 23u32);
                // Here the bitrate (kbit/s) is only an upper limit. The
                // default of 2048 would hold the quality back; much more than
                // this marks the file as too demanding for older players.
                element.set_property("bitrate", 50_000u32);
                element.set_property_from_str("speed-preset", "faster");
            } else if AAC_ENCODERS.contains(&name.as_str()) {
                element.set_property_from_str("bitrate", "192000");
                trim_lead_in(&element, aac_lead_in(&name));
            }
        }

        pipeline
            .set_state(gst::State::Playing)
            .map_err(|_| "The export could not start.".to_string())?;
        Ok(Export {
            pipeline,
            _engine: engine,
            duration: model.duration(),
        })
    }

    pub fn pipeline(&self) -> &ges::Pipeline {
        &self.pipeline
    }

    /// How far along the export is, from 0 to 1.
    pub fn progress(&self) -> f64 {
        let pos = self
            .pipeline
            .query_position::<gst::ClockTime>()
            .map(|p| p.nseconds())
            .unwrap_or(0);
        (pos as f64 / self.duration.max(1) as f64).clamp(0.0, 1.0)
    }

    /// Stops the export (finished or not).
    pub fn stop(&self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

impl Drop for Export {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Where a cover box has to go to follow something.
#[derive(Debug)]
pub struct Followed {
    pub keys: Vec<BoxKey>,
    pub lost: Option<Lost>,
    /// Stopped early, at this moment.
    pub stopped: Option<Ns>,
}

/// Following something through the edit, in the background.
pub struct Following {
    pipeline: ges::Pipeline,
    _engine: Engine,
    shared: Arc<FollowShared>,
    from: Ns,
    until: Ns,
}

#[derive(Default)]
struct FollowShared {
    stop: AtomicBool,
    /// The last moment looked at.
    at: AtomicU64,
    result: Mutex<Option<Result<Followed, String>>>,
}

impl Following {
    /// Follows what is in `rect` at the moment `from`, up to `until`.
    pub fn start(model: &Model, rect: Rect, from: Ns, until: Ns) -> Result<Following, String> {
        // Boxes and titles would be in the way.
        let model = model.only_pictures();
        let mut engine = Engine::new();
        engine.sync(&model)?;
        let format = engine.format().ok_or("There is no picture to follow.")?;
        // From the beginning of the frame, so that the frames looked at are
        // the ones that will be shown.
        let frame = |t: Ns| t as u128 * format.fps_n.max(1) as u128 / format.fps_d.max(1) as u128;
        let n = frame(from + 1000) / SECOND as u128;
        let from = (n * SECOND as u128 * format.fps_d.max(1) as u128)
            .div_ceil(format.fps_n.max(1) as u128) as Ns;
        // Just inside it: right at its start, GStreamer 1.28 gives the frame
        // before.
        let from = from + 1;
        let until = until.min(model.duration());
        if from >= until {
            return Err("There is no video after this moment.".into());
        }

        // A smaller picture is faster to search, but a small thing needs its
        // detail.
        let (w, h) = even_size(format);
        let (w, h) = (w as f64, h as f64);
        let thin = (rect.w * w).min(rect.h * h).max(1.0);
        // A small box can hold something smaller still, like a mouse pointer.
        let small = (rect.w * w).max(rect.h * h) * 1920.0 / w.max(1920.0) <= 320.0;
        let detail = if small { 1.0 } else { 24.0 / thin };
        let scale = detail.max(640.0 / w).min(1920.0 / w).min(1.0);
        let size = |v: f64| ((v * scale / 4.0).round() as i32 * 4).max(16);
        let bin = gst::parse::bin_from_description(
            &format!(
                "videoconvertscale ! video/x-raw,format=GRAY8,width={},height={},\
                 pixel-aspect-ratio=1/1 ! appsink name=sink sync=false max-buffers=4",
                size(w),
                size(h)
            ),
            true,
        )
        .map_err(|e| e.to_string())?;
        let sink = bin
            .by_name("sink")
            .and_then(|e| e.downcast::<gst_app::AppSink>().ok())
            .ok_or("Cannot read the video.")?;
        let pipeline = ges::Pipeline::new();
        pipeline
            .set_timeline(engine.timeline())
            .map_err(|e| e.to_string())?;
        pipeline.set_property("video-sink", &bin);
        // The timeline always has sound, here only silence: thrown away.
        let silence = gst::ElementFactory::make("fakesink")
            .property("sync", false)
            .build()
            .map_err(|e| e.to_string())?;
        pipeline.set_property("audio-sink", &silence);
        pipeline
            .set_state(gst::State::Paused)
            .map_err(|_| "Cannot read the video.".to_string())?;

        let shared = Arc::new(FollowShared::default());
        shared.at.store(from, Ordering::Relaxed);
        let (s, p) = (shared.clone(), pipeline.clone().upcast::<gst::Pipeline>());
        std::thread::spawn(move || {
            let result = follow(&p, &sink, &s, rect, from, until);
            *s.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
        });
        Ok(Following {
            pipeline,
            _engine: engine,
            shared,
            from,
            until,
        })
    }

    /// How far along it is, from 0 to 1.
    pub fn progress(&self) -> f64 {
        let at = self.shared.at.load(Ordering::Relaxed);
        (at.saturating_sub(self.from) as f64 / (self.until - self.from) as f64).clamp(0.0, 1.0)
    }

    /// Stops early. The result is then what was found so far.
    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }

    /// What was found, once it is done.
    pub fn result(&self) -> Option<Result<Followed, String>> {
        self.shared
            .result
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }
}

impl Drop for Following {
    fn drop(&mut self) {
        self.stop();
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

/// The work of `Following`, on its own thread.
fn follow(
    pipeline: &gst::Pipeline,
    sink: &gst_app::AppSink,
    shared: &FollowShared,
    rect: Rect,
    from: Ns,
    until: Ns,
) -> Result<Followed, String> {
    let fail = "Cannot read the video.";
    let bus = pipeline.bus().ok_or(fail)?;
    let stopped = || shared.stop.load(Ordering::Relaxed);
    // Ready first: a seek before that can be ignored.
    let mut waited = 0;
    loop {
        let (result, state, _) = pipeline.state(gst::ClockTime::from_mseconds(200));
        waited += 1;
        // ("Async" means that it is still busy.)
        if result == Ok(gst::StateChangeSuccess::Success) && state == gst::State::Paused {
            break;
        }
        if result.is_err() || waited > 150 || stopped() {
            return Err(fail.into());
        }
    }
    let go_to = |t: Ns| {
        pipeline.seek(
            1.0,
            gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
            gst::SeekType::Set,
            gst::ClockTime::from_nseconds(t),
            gst::SeekType::Set,
            gst::ClockTime::from_nseconds(until),
        )
    };
    go_to(from).map_err(|_| fail)?;
    pipeline.set_state(gst::State::Playing).map_err(|_| fail)?;

    let mut tracker: Option<Tracker> = None;
    let mut waited = 0;
    // The first moment not looked at yet.
    let mut next = from;
    // Going back takes a moment. Until this picture comes, the ones that were
    // on their way still arrive.
    let mut going_back: Option<Ns> = None;
    let mut late = 0;
    while !stopped() {
        let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_mseconds(200)) else {
            if sink.is_eos() && going_back.is_none() {
                break;
            }
            if let Some(msg) = bus.pop_filtered(&[gst::MessageType::Error])
                && let gst::MessageView::Error(e) = msg.view()
            {
                return Err(e.error().to_string());
            }
            waited += 1;
            if waited % 25 == 0 {
                // Nothing for 5 seconds. On a very busy computer the preview
                // sometimes gets stuck after a seek: seek again.
                if waited > 100 {
                    return Err(fail.into());
                }
                let _ = go_to(next);
            }
            continue;
        };
        let Some(t) = sample.buffer().and_then(|b| b.pts()).map(|t| t.nseconds()) else {
            continue;
        };
        if let Some(back) = going_back {
            if t > back + 1_000_000 {
                late += 1;
                if late % 100 == 0 {
                    if late > 500 {
                        return Err(fail.into());
                    }
                    let _ = go_to(next + 1);
                }
                continue;
            }
            going_back = None;
        }
        waited = 0;
        let Some(picture) = grey_picture(&sample) else {
            continue;
        };
        if t + 1000 < next {
            continue; // the seek went to an earlier picture
        }
        if t >= until {
            break;
        }
        next = t + 1_000_000;
        shared.at.store(t, Ordering::Relaxed);
        match &mut tracker {
            None => tracker = Some(Tracker::new(&picture, rect, t)?),
            Some(tracker) => {
                if let Some(back) = tracker.next(&picture, t) {
                    // (Just inside that frame, see above.)
                    go_to(back + 1).map_err(|_| fail)?;
                    next = back;
                    going_back = Some(back);
                    late = 0;
                }
            }
        }
    }
    let tracker = tracker.ok_or(fail)?;
    Ok(Followed {
        keys: tracker.keys(),
        lost: tracker.lost(),
        stopped: stopped().then_some(shared.at.load(Ordering::Relaxed)),
    })
}

fn grey_picture(sample: &gst::Sample) -> Option<Picture> {
    let info = gst_video::VideoInfo::from_caps(sample.caps()?).ok()?;
    let (width, height) = (info.width() as usize, info.height() as usize);
    let stride = info.stride()[0] as usize;
    let map = sample.buffer()?.map_readable().ok()?;
    let mut data = Vec::with_capacity(width * height);
    for row in map.chunks(stride).take(height) {
        data.extend_from_slice(row.get(..width)?);
    }
    (data.len() == width * height).then_some(Picture {
        width,
        height,
        data,
    })
}

/// Reads a file's sound: peaks and loudness, `BLOCKS_PER_SECOND` blocks a second.
/// Slow for long files: run it off the main thread.
/// Set while the preview plays. Reading waveforms then waits, so it doesn't
/// take the computer's time from playback (which made the start skip).
pub static PLAYBACK_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn waveform(uri: &str) -> Result<Waveform, String> {
    // One file at a time, so several imports don't all decode at once.
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    const RATE: u32 = 8000;
    let per_peak = (RATE / BLOCKS_PER_SECOND) as usize;

    let pipeline = gst::Pipeline::new();
    // Only sound is decoded; any picture stream stays compressed and is thrown away.
    let decode = gst::ElementFactory::make("uridecodebin")
        .property("uri", uri)
        .property("caps", gst::Caps::builder("audio/x-raw").build())
        .build()
        .map_err(|e| e.to_string())?;
    let bin = gst::parse::bin_from_description(
        &format!(
            "audioconvert ! audioresample ! audio/x-raw,format=F32LE,channels=1,rate={RATE} ! appsink name=sink sync=false max-buffers=8"
        ),
        true,
    )
    .map_err(|e| e.to_string())?;
    let sink = bin
        .by_name("sink")
        .and_then(|e| e.downcast::<gst_app::AppSink>().ok())
        .ok_or("no appsink")?;
    pipeline
        .add_many([&decode, bin.upcast_ref()])
        .map_err(|e| e.to_string())?;

    let audio_in = bin.static_pad("sink").ok_or("no sink pad")?;
    let pipeline_weak = pipeline.downgrade();
    decode.connect_pad_added(move |_, pad| {
        let is_audio = pad
            .current_caps()
            .and_then(|c| c.structure(0).map(|s| s.name().starts_with("audio/x-raw")))
            .unwrap_or(false);
        if is_audio && !audio_in.is_linked() {
            let _ = pad.link(&audio_in);
        } else if let Some(pipeline) = pipeline_weak.upgrade() {
            // Not wanted: send it to a fakesink so it doesn't stall the rest.
            if let Ok(fake) = gst::ElementFactory::make("fakesink")
                .property("sync", false)
                .build()
            {
                let _ = pipeline.add(&fake);
                let _ = fake.sync_state_with_parent();
                if let Some(p) = fake.static_pad("sink") {
                    let _ = pad.link(&p);
                }
            }
        }
    });

    let bus = pipeline.bus().ok_or("no bus")?;
    pipeline
        .set_state(gst::State::Playing)
        .map_err(|e| e.to_string())?;

    let mut wave = Waveform::default();
    let (mut current, mut power, mut count) = (0f32, 0f64, 0usize);
    let result = loop {
        // While the preview plays, wait (the small appsink queue makes the
        // decoder wait too).
        while PLAYBACK_BUSY.load(std::sync::atomic::Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        if let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_mseconds(200)) {
            let Some(buffer) = sample.buffer() else {
                continue;
            };
            let Ok(map) = buffer.map_readable() else {
                continue;
            };
            for chunk in map.as_slice().chunks_exact(4) {
                let v = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]).abs();
                current = current.max(v);
                power += (v as f64) * (v as f64);
                count += 1;
                if count == per_peak {
                    wave.peaks.push(current.min(1.0));
                    wave.rms
                        .push(((power / count as f64).sqrt() as f32).min(1.0));
                    (current, power, count) = (0.0, 0.0, 0);
                }
            }
            continue;
        }
        if sink.is_eos() {
            break Ok(());
        }
        // Nothing arrived: stop if the pipeline reported a problem.
        if let Some(msg) = bus.pop_filtered(&[gst::MessageType::Error, gst::MessageType::Eos]) {
            match msg.view() {
                gst::MessageView::Error(err) => break Err(err.error().to_string()),
                _ => break Ok(()),
            }
        }
    };
    let _ = pipeline.set_state(gst::State::Null);
    result?;
    if count > 0 {
        wave.peaks.push(current.min(1.0));
        wave.rms
            .push(((power / count as f64).sqrt() as f32).min(1.0));
    }
    Ok(wave)
}

/// How much of the video file a freeze frame uses: well within one frame.
const MOMENT: Ns = 1_000_000;

/// Where in a video file to hold the picture that shows at `t`, so that the
/// `MOMENT` from there is all inside that one picture. After the last picture
/// of the file (its sound can be longer), that is the last one.
/// Takes a moment: run it off the main thread.
pub fn moment_of_picture(uri: &str, t: Ns) -> Result<Ns, String> {
    let bad = "Cannot read the picture at the red line.";
    let pipeline = gst::parse::launch(
        "uridecodebin name=file caps=video/x-raw \
         ! appsink name=sink sync=false max-buffers=2",
    )
    .map_err(|e| e.to_string())?
    .downcast::<gst::Pipeline>()
    .map_err(|_| bad)?;
    let pipeline = StopLater(pipeline);
    let file = pipeline.0.by_name("file").ok_or(bad)?;
    file.set_property("uri", uri);
    let sink = pipeline
        .0
        .by_name("sink")
        .and_then(|e| e.downcast::<gst_app::AppSink>().ok())
        .ok_or(bad)?;
    let ready = || {
        let (result, state, _) = pipeline.0.state(gst::ClockTime::from_seconds(15));
        result.is_ok() && state == gst::State::Paused
    };
    let _ = pipeline.0.set_state(gst::State::Paused);
    if !ready() {
        return Err(bad.into());
    }
    // From when to when a picture shows. Its start is not before the place
    // that was asked for: the reader trims it.
    let span = |s: &gst::Sample| -> Option<(Ns, Ns)> {
        let segment = s.segment()?.downcast_ref::<gst::ClockTime>()?;
        let buffer = s.buffer()?;
        let from = segment.to_stream_time(buffer.pts()?)?.nseconds();
        let len = buffer.duration().map_or(SECOND / 60, |d| d.nseconds());
        Some((from, from + len))
    };
    // Rounding can put `t` a hair before the picture it should start.
    let t = t + MOMENT / 2;
    // Further and further back, until there is a picture.
    for back in [0, SECOND / 5, SECOND, 5 * SECOND, t] {
        let from = t.saturating_sub(back);
        let seek = gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE;
        let _ = pipeline.0.set_state(gst::State::Paused);
        if pipeline
            .0
            .seek_simple(seek, gst::ClockTime::from_nseconds(from))
            .is_err()
        {
            continue;
        }
        let _ = pipeline.0.set_state(gst::State::Playing);
        let mut found = None;
        while let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_seconds(15)) {
            match span(&sample) {
                Some((a, _)) if a > t && found.is_some() => break,
                Some(s) => found = Some(s),
                None => {}
            }
            if found.is_some_and(|(_, b)| b > t) {
                break;
            }
        }
        if let Some((a, b)) = found {
            // (Its end can be rounded up into the next picture.)
            let b = b.saturating_sub(2);
            // The middle of what is left of the picture.
            let a = if b > t { a.max(t) } else { a };
            return Ok(((a + b).saturating_sub(MOMENT) / 2).min(b.saturating_sub(MOMENT)));
        }
    }
    Err(bad.into())
}

/// A pipeline that is always stopped again, also after an error.
struct StopLater(gst::Pipeline);

impl Drop for StopLater {
    fn drop(&mut self) {
        let _ = self.0.set_state(gst::State::Null);
    }
}

/// A slowed-down clip shows each picture for several frames, but videorate
/// makes only one or a few of the last picture. Under a box or a title, the
/// missing frames were black. Adds them.
fn hold_last_picture(effect: &ges::Effect, speed: f64) -> Result<(), String> {
    let bin = effect
        .element()
        .and_then(|e| e.downcast::<gst::Bin>().ok())
        .ok_or("Cannot change the speed")?;
    let pad = |name: &str, pad: &str| {
        bin.by_name(name)
            .and_then(|e| e.static_pad(pad))
            .ok_or("Cannot change the speed")
    };
    // How long the pictures that come out should last.
    let length = Arc::new(AtomicU64::new(0));
    let l = length.clone();
    pad("whole", "sink")?.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
        if let Some(gst::EventView::Segment(s)) = info.event().map(|e| e.view())
            && let Some(s) = s.segment().downcast_ref::<gst::ClockTime>()
        {
            let len = s.stop().zip(s.start()).map(|(b, a)| b.saturating_sub(a));
            let len = len.map_or(0, |l| l.nseconds()) as f64 / speed;
            l.store(len as u64, Ordering::Relaxed);
        }
        gst::PadProbeReturn::Ok
    });
    let last: Mutex<Option<gst::Buffer>> = Mutex::new(None);
    pad("rate", "src")?.add_probe(
        gst::PadProbeType::BUFFER | gst::PadProbeType::EVENT_DOWNSTREAM,
        move |pad, info| {
            let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(buffer) = info.buffer() {
                *last = Some(buffer.clone());
                return gst::PadProbeReturn::Ok;
            }
            match info.event().map(|e| e.type_()) {
                Some(gst::EventType::Eos) => {}
                Some(gst::EventType::FlushStop | gst::EventType::Segment) => {
                    *last = None;
                    return gst::PadProbeReturn::Ok;
                }
                _ => return gst::PadProbeReturn::Ok,
            }
            let end = gst::ClockTime::from_nseconds(length.load(Ordering::Relaxed));
            if let Some(mut buffer) = last.take()
                && let (Some(mut t), Some(frame)) = (buffer.pts(), buffer.duration())
                && frame > gst::ClockTime::ZERO
                && let Some(peer) = pad.peer()
            {
                // Not for less than half a frame.
                while t + frame + frame / 2 < end {
                    t += frame;
                    buffer.make_mut().set_pts(t);
                    if peer.chain(buffer.clone()).is_err() {
                        break;
                    }
                }
            }
            gst::PadProbeReturn::Ok
        },
    );
    Ok(())
}

/// The element that cuts off what `crop_picture` doesn't want.
const CROP: &str = "videocrop name=crop";

/// Makes the part `frame` of a clip's picture fill the screen. The size of
/// the picture is only known for sure (a phone's video may be stored on its
/// side) when it arrives, so what to cut off is worked out then.
fn crop_picture(
    effect: &ges::Effect,
    clip: &ges::Clip,
    frame: Rect,
    format: VideoFormat,
) -> Result<(), String> {
    let (w, h) = even_size(format);
    let crop = effect
        .element()
        .and_then(|e| e.downcast::<gst::Bin>().ok())
        .and_then(|b| b.by_name("crop"))
        .ok_or("Cannot crop the picture")?;
    let pad = crop.static_pad("sink").ok_or("Cannot crop the picture")?;
    let crop = crop.downgrade();
    pad.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
        if let Some(gst::EventView::Caps(caps)) = info.event().map(|e| e.view())
            && let Ok(v) = gst_video::VideoInfo::from_caps(caps.caps())
            && let Some(crop) = crop.upgrade()
        {
            let shapes = Shapes {
                picture: display_shape(&v),
                screen: w as f64 / h as f64,
            };
            let cut = shapes.cut_off(frame, (v.width(), v.height()));
            for (side, pixels) in ["left", "top", "right", "bottom"].into_iter().zip(cut) {
                crop.set_property(side, pixels);
            }
        }
        gst::PadProbeReturn::Ok
    });
    for (name, value) in [("posx", 0), ("posy", 0), ("width", w), ("height", h)] {
        clip.set_child_property(name, value.to_value())
            .map_err(|e| format!("Cannot zoom the picture: {e}"))?;
    }
    Ok(())
}

/// Whether a video or photo has a note to turn it a quarter when shown.
fn on_its_side(v: &gst_pbutils::DiscovererVideoInfo) -> bool {
    v.tags().is_some_and(|tags| {
        tags.get::<gst::tags::ImageOrientation>()
            .is_some_and(|o| o.get().ends_with("rotate-90") || o.get().ends_with("rotate-270"))
    })
}

/// Width / height as the picture is seen (its pixels may not be square).
fn display_shape(v: &gst_video::VideoInfo) -> f64 {
    let par = v.par();
    v.width().max(1) as f64 * par.numer().max(1) as f64
        / (v.height().max(1) as f64 * par.denom().max(1) as f64)
}

/// The size of the finished video. H.264 needs even numbers.
pub fn even_size(f: VideoFormat) -> (i32, i32) {
    ((f.width.max(2) & !1) as i32, (f.height.max(2) & !1) as i32)
}

/// One picture of a file.
pub struct Still {
    pub width: i32,
    pub height: i32,
    /// Bytes from one row to the next.
    pub stride: i32,
    /// Blue, green, red and an unused byte for each pixel.
    pub data: Vec<u8>,
}

/// Reads the picture `t` into a file (0 for a photo), no bigger than 1600
/// pixels each way.
/// Takes a moment: run it off the main thread.
pub fn still(uri: &str, t: Ns) -> Result<Still, String> {
    let pipeline = gst::parse::launch(
        "uridecodebin name=file caps=video/x-raw \
         ! videoconvert ! videoflip video-direction=auto ! videoconvert ! videoscale \
         ! video/x-raw,format=BGRx,width=[1,1600],height=[1,1600],pixel-aspect-ratio=1/1 \
         ! appsink name=sink sync=false max-buffers=1",
    )
    .map_err(|e| e.to_string())?
    .downcast::<gst::Pipeline>()
    .map_err(|_| "Cannot read the picture.")?;
    let pipeline = StopLater(pipeline);
    let file = pipeline
        .0
        .by_name("file")
        .ok_or("Cannot read the picture.")?;
    file.set_property("uri", uri);
    let sink = pipeline
        .0
        .by_name("sink")
        .and_then(|e| e.downcast::<gst_app::AppSink>().ok())
        .ok_or("Cannot read the picture.")?;
    let wait = gst::ClockTime::from_seconds(15);
    let ready = || {
        let (result, state, _) = pipeline.0.state(wait);
        result.is_ok() && state == gst::State::Paused
    };
    let _ = pipeline.0.set_state(gst::State::Paused);
    if !ready() {
        return Err("Cannot read the picture.".into());
    }
    let pull = || sink.try_pull_preroll(gst::ClockTime::from_seconds(5));
    let go_to = |t: Ns| {
        let seek = gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE;
        if pipeline
            .0
            .seek_simple(seek, gst::ClockTime::from_nseconds(t))
            .is_ok()
        {
            ready();
        }
    };
    let sample = if t == 0 {
        pull()
    } else {
        go_to(t);
        pull().or_else(|| {
            // The very end of a file can have no picture: take the first one.
            go_to(0);
            pull()
        })
    };
    let sample = sample.ok_or("Cannot read the picture.")?;
    let info = sample
        .caps()
        .and_then(|c| gst_video::VideoInfo::from_caps(c).ok())
        .ok_or("Cannot read the picture.")?;
    let data = sample
        .buffer()
        .and_then(|b| b.map_readable().ok())
        .ok_or("Cannot read the picture.")?;
    Ok(Still {
        width: info.width() as i32,
        height: info.height() as i32,
        stride: info.stride()[0],
        data: data.to_vec(),
    })
}

/// The element whose frames `paint_effects` paints on.
const PAINT: &str = "videoconvert ! video/x-raw,format={I420,A420} ! identity name=effect-painter";

/// Paints a clip's transitions and look on its frames as they pass. The
/// frames are only touched while there is something to change, so the rest of
/// the clip plays as if it had no effects.
/// `after_speed`: they are painted after the speed change, not before it.
fn paint_effects(
    effect: &ges::Effect,
    mut painter: Painter,
    speed: f64,
    after_speed: bool,
) -> Result<(), String> {
    use gst_video::prelude::*;
    let bin = effect
        .element()
        .and_then(|e| e.downcast::<gst::Bin>().ok())
        .ok_or("Cannot show an effect")?;
    // After the speed change times count from where playback started, so
    // remember how far into the clip that was.
    let began = Arc::new(AtomicU64::new(0));
    if after_speed {
        let began = began.clone();
        bin.by_name("whole")
            .and_then(|e| e.static_pad("sink"))
            .ok_or("Cannot show an effect")?
            .add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
                if let Some(gst::EventView::Segment(s)) = info.event().map(|e| e.view())
                    && let Some(s) = s.segment().downcast_ref::<gst::ClockTime>()
                    && let Some(t) = s.start().and_then(|t| s.to_stream_time(t))
                {
                    let t = t.nseconds() as f64 / speed;
                    began.store(t as u64, Ordering::Relaxed);
                }
                gst::PadProbeReturn::Ok
            });
    }
    let pad = bin
        .by_name("effect-painter")
        .and_then(|i| i.static_pad("src"))
        .ok_or("Cannot show an effect: no painter")?;
    let mut format: Option<(gst::Caps, gst_video::VideoInfo)> = None;
    let painter = std::sync::Mutex::new(move |pad: &gst::Pad, buffer: &mut gst::Buffer| {
        let t = if after_speed {
            began.load(Ordering::Relaxed) + buffer.pts()?.nseconds()
        } else {
            // Stream time runs from 0 at the start of the clip (whichever
            // part of the file it plays), at the file's own speed.
            let segment = pad.sticky_event::<gst::event::Segment>(0)?;
            let t = segment
                .segment()
                .downcast_ref::<gst::ClockTime>()?
                .to_stream_time(buffer.pts())?;
            (t.nseconds() as f64 / speed) as Ns
        };
        if !painter.changes(t) {
            return None;
        }
        let caps = pad.current_caps()?;
        if format.as_ref().is_none_or(|(c, _)| *c != caps) {
            let info = gst_video::VideoInfo::from_caps(&caps).ok()?;
            format = Some((caps, info));
        }
        let (_, info) = format.as_ref()?;
        let mut frame =
            gst_video::VideoFrameRef::from_buffer_ref_writable(buffer.make_mut(), info).ok()?;
        let mut strides = [0; 4];
        for (to, &from) in strides.iter_mut().zip(info.stride()) {
            *to = from as usize;
        }
        painter.paint(
            &mut Frame {
                planes: frame.planes_data_mut(),
                strides,
                width: info.width() as usize,
                height: info.height() as usize,
                full_range: info.colorimetry().range() == gst_video::VideoColorRange::Range0_255,
            },
            t,
        );
        Some(())
    });
    pad.add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
        if let Some(buffer) = info.buffer_mut() {
            let mut paint = painter.lock().unwrap_or_else(|e| e.into_inner());
            paint(pad, buffer);
        }
        gst::PadProbeReturn::Ok
    });
    Ok(())
}

/// Takes control of a clip's volume, for its `SoundCurve`.
fn sound_control(
    sound: &ges::TimelineElement,
) -> Result<gst_controller::InterpolationControlSource, String> {
    use gst_controller::prelude::*;
    let source = sound
        .downcast_ref::<ges::TrackElement>()
        .ok_or("Cannot change the volume over time")?;
    source.set_auto_clamp_control_sources(false);
    let control = gst_controller::InterpolationControlSource::new();
    control.set_mode(gst_controller::InterpolationMode::Linear);
    if source.set_control_source(&control, "volume", "direct-absolute") {
        Ok(control)
    } else {
        Err("Cannot change the volume over time".into())
    }
}

/// Makes the GES clip that shows one title.
fn place_title(
    layer: &ges::Layer,
    title: &Title,
    start: Ns,
    format: VideoFormat,
) -> Result<ges::Clip, String> {
    let fail = |e: &dyn std::fmt::Display| format!("Cannot show a title: {e}");
    let (w, h) = (format.width.max(2) & !1, format.height.max(2) & !1);
    let band = titles::band(title, w, h);
    let asset = ges::Asset::request::<ges::TestClip>(None).map_err(|e| fail(&e))?;
    let clip = layer
        .add_asset_full(
            &asset,
            Some(gst::ClockTime::from_nseconds(start)),
            Some(gst::ClockTime::ZERO),
            Some(gst::ClockTime::from_nseconds(title.duration)),
            ges::TrackType::VIDEO,
        )
        .map_err(|e| fail(&e))?;
    let test = clip
        .downcast_ref::<ges::TestClip>()
        .ok_or(fail(&"no clip"))?;
    test.set_vpattern(ges::VideoTestPattern::SolidColor);
    clip.set_child_property("foreground-color", 0u32.to_value())
        .map_err(|e| fail(&e))?;
    for (name, value) in [
        ("posx", 0),
        ("posy", band.0),
        ("width", w as i32),
        ("height", band.1),
    ] {
        clip.set_child_property(name, value.to_value())
            .map_err(|e| fail(&e))?;
    }
    // Only the rows the title touches are made, then painted on their way
    // to the mixer.
    let effect = ges::Effect::new(&format!(
        "videoconvertscale method=nearest-neighbour add-borders=false ! \
         video/x-raw,format=BGRA,width={w},height={},pixel-aspect-ratio=1/1 ! \
         identity name=title-painter",
        band.1
    ))
    .map_err(|e| fail(&e))?;
    clip.add(&effect).map_err(|e| fail(&e))?;
    let pad = effect
        .element()
        .and_then(|e| e.downcast::<gst::Bin>().ok())
        .and_then(|b| b.by_name("title-painter"))
        .and_then(|i| i.static_pad("src"))
        .ok_or(fail(&"no painter"))?;
    let title = title.clone();
    let still: std::sync::Mutex<Option<Vec<u8>>> = std::sync::Mutex::new(None);
    pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        if let Some(buffer) = info.buffer_mut() {
            let t = buffer.pts().map_or(0, |t| t.nseconds());
            let buffer = buffer.make_mut();
            if let Ok(mut map) = buffer.map_writable() {
                let mut still = still.lock().unwrap_or_else(|e| e.into_inner());
                let mut put = |data: &[u8]| {
                    if data.len() == map.len() {
                        map.copy_from_slice(data);
                    }
                };
                if !titles::is_still(&title, t) {
                    if let Some(data) = titles::pixels(&title, w, h, band, t) {
                        put(&data);
                    }
                } else {
                    if still.is_none() {
                        *still = titles::pixels(&title, w, h, band, t);
                    }
                    if let Some(data) = still.as_deref() {
                        put(data);
                    }
                }
            }
        }
        gst::PadProbeReturn::Ok
    });
    Ok(clip)
}

/// Turns a box into the oval that fills it.
fn round_off(clip: &ges::Clip, color: u32) -> Result<(), String> {
    // The oval is painted this big, then the mixer stretches it over the box.
    const SIZE: usize = 512;
    let effect = ges::Effect::new(&format!(
        "videoconvertscale method=nearest-neighbour add-borders=false ! \
         video/x-raw,format=BGRA,width={SIZE},height={SIZE},pixel-aspect-ratio=1/1 ! \
         identity name=oval"
    ))
    .map_err(|e| format!("Cannot draw a round box: {e}"))?;
    clip.add(&effect)
        .map_err(|e| format!("Cannot draw a round box: {e}"))?;
    let pad = effect
        .element()
        .and_then(|e| e.downcast::<gst::Bin>().ok())
        .and_then(|b| b.by_name("oval"))
        .and_then(|i| i.static_pad("src"))
        .ok_or("Cannot draw a round box")?;
    let [_, r, g, b] = color.to_be_bytes();
    let half = SIZE as f64 / 2.0;
    let mut oval = Vec::with_capacity(SIZE * SIZE * 4);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let from_middle = (x as f64 + 0.5 - half).hypot(y as f64 + 0.5 - half);
            let inside = (half - from_middle).clamp(0.0, 1.0);
            oval.extend([b, g, r, (inside * 255.0) as u8]);
        }
    }
    pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        if let Some(buffer) = info.buffer_mut()
            && let Ok(mut map) = buffer.make_mut().map_writable()
            && map.len() == oval.len()
        {
            map.copy_from_slice(&oval);
        }
        gst::PadProbeReturn::Ok
    });
    Ok(())
}

/// Makes a moving box glide: its place, size and on/off follow the box's
/// points, using GStreamer control sources on the box's picture. The clip
/// begins at 0, before the box does.
fn animate_box(clip: &ges::Clip, b: &CoverBox, end: Ns, fw: f64, fh: f64) -> Result<(), String> {
    use gst_controller::prelude::*;
    let source = clip
        .children(false)
        .into_iter()
        // (A round box also has an effect.)
        .filter(|c| c.is::<ges::Source>())
        .find_map(|c| c.downcast::<ges::TrackElement>().ok())
        .ok_or("Cannot move a box")?;
    // Moments to pin down: the box's start and end, and every point inside.
    let mut times: Vec<Ns> = vec![b.start, end];
    times.extend(b.keys.iter().map(|k| k.t.clamp(b.start, end)));
    times.sort();
    times.dedup();
    let at = gst::ClockTime::from_nseconds;
    let curve = |name: &str, mode, value: &dyn Fn(Ns) -> f64| -> Result<(), String> {
        let cs = gst_controller::InterpolationControlSource::new();
        cs.set_mode(mode);
        for &t in &times {
            cs.set(at(t), value(t));
        }
        // An on/off change happens at its moment, not gradually: pin the
        // value just before each point too.
        if mode == gst_controller::InterpolationMode::None {
            if b.start > 0 {
                cs.set(gst::ClockTime::ZERO, 0.0);
                cs.set(at(b.start - 1), 0.0);
            }
            for k in &b.keys {
                if k.t > b.start && k.t <= end {
                    cs.set(at(k.t - 1), value(k.t - 1));
                }
            }
        }
        if source.set_control_source(&cs, name, "direct-absolute") {
            Ok(())
        } else {
            Err(format!("Cannot move a box ({name})"))
        }
    };
    use gst_controller::InterpolationMode::{Linear, None as Step};
    curve("posx", Linear, &|t| (b.rect_at(t).x * fw).round())?;
    curve("posy", Linear, &|t| (b.rect_at(t).y * fh).round())?;
    curve("width", Linear, &|t| (b.rect_at(t).w * fw).round().max(2.0))?;
    curve("height", Linear, &|t| {
        (b.rect_at(t).h * fh).round().max(2.0)
    })?;
    curve("alpha", Step, &|t| if b.visible_at(t) { 1.0 } else { 0.0 })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// GES must not be used by two tests at once, so each test holds this lock.
    fn init() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        gst::init().unwrap();
        ges::init().unwrap();
        guard
    }

    fn media(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/media")
            .join(name)
    }

    fn near(a: Ns, b: Ns) -> bool {
        a.abs_diff(b) < 100_000_000
    }

    /// (layer index, start, duration, has video, has audio) for every GES clip.
    fn ges_clips(e: &Engine) -> Vec<(usize, Ns, Ns, bool, bool)> {
        let mut out = Vec::new();
        for (i, lane) in Lane::ALL.iter().enumerate() {
            for c in e.layers[lane].clips() {
                let kinds: Vec<_> = c
                    .children(false)
                    .iter()
                    .filter_map(|t| {
                        t.downcast_ref::<ges::TrackElement>()
                            .map(|t| t.track_type())
                    })
                    .collect();
                out.push((
                    i,
                    c.start().nseconds(),
                    c.duration().nseconds(),
                    kinds.contains(&ges::TrackType::VIDEO),
                    kinds.contains(&ges::TrackType::AUDIO),
                ));
            }
        }
        out.sort_by_key(|c| (c.0, c.1));
        out
    }

    #[test]
    fn probes_mp4_and_mp3() {
        let _ges = init();
        let mut e = Engine::new();
        let v = e.probe(&media("sample.mp4")).unwrap();
        assert!(v.has_video && v.has_audio);
        assert!(near(v.duration, 2 * SECOND));
        let a = e.probe(&media("sample.mp3")).unwrap();
        assert!(!a.has_video && a.has_audio);
        assert!(near(a.duration, 3 * SECOND));
    }

    #[test]
    fn rejects_non_media_and_missing_files() {
        let _ges = init();
        let mut e = Engine::new();
        assert!(e.probe(Path::new(file!())).is_err());
        assert!(e.probe(&media("does-not-exist.mp4")).is_err());
    }

    #[test]
    fn timeline_follows_the_model() {
        let _ges = init();
        let mut e = Engine::new();
        let mut m = Model::new();
        let v = m.add_source(e.probe(&media("sample.mp4")).unwrap());
        let a = m.add_source(e.probe(&media("sample.mp3")).unwrap());
        let first = m.append(v).unwrap();
        m.append(v).unwrap();
        m.append(a).unwrap();
        e.sync(&m).unwrap();
        let clips = ges_clips(&e);
        assert_eq!(clips.len(), 3);
        assert!(
            clips[0].3 && clips[0].4,
            "linked clip has picture and sound"
        );
        assert!(near(e.timeline().duration().nseconds(), m.duration()));

        m.ungroup(&[first]).unwrap();
        m.split(&[], SECOND).unwrap();
        e.sync(&m).unwrap();
        let clips = ges_clips(&e);
        // Video lane: first (video only) cut in two + second (linked);
        // Audio lane: first's sound cut in two; MP3 lane: cut in two.
        assert_eq!(clips.iter().filter(|c| c.0 == 0).count(), 3);
        assert_eq!(clips.iter().filter(|c| c.0 == 1).count(), 2);
        assert_eq!(clips.iter().filter(|c| c.0 == 2).count(), 2);
        assert!(clips[0].3 && !clips[0].4, "ungrouped video has no sound");
        assert!(clips.iter().filter(|c| c.0 == 1).all(|c| !c.3 && c.4));

        m.delete_range(0, SECOND).unwrap();
        e.sync(&m).unwrap();
        assert!(near(e.timeline().duration().nseconds(), m.duration()));
        assert!(near(m.duration(), 3 * SECOND));
    }

    #[test]
    fn waveform_of_mp3_and_mp4() {
        let _ges = init();
        let uri = |n| {
            gst::glib::filename_to_uri(media(n), None)
                .unwrap()
                .to_string()
        };
        let w = waveform(&uri("sample.mp3")).unwrap();
        assert_eq!(w.peaks.len(), w.rms.len());
        // A sine wave's average power is its peak divided by the square root of 2.
        let ratio = w.rms[50] / w.peaks[50];
        assert!((ratio - 0.707).abs() < 0.05, "{ratio}");
        let p = w.peaks;
        assert!(
            (140..=160).contains(&p.len()),
            "3 s at 50/s, got {}",
            p.len()
        );
        assert!(
            p.iter().skip(10).take(100).all(|&v| v > 0.08 && v < 0.2),
            "a steady tone at 1/8 volume"
        );
        let p = waveform(&uri("sample.mp4")).unwrap().peaks;
        assert!(
            (90..=110).contains(&p.len()),
            "2 s at 50/s, got {}",
            p.len()
        );
    }

    #[test]
    fn exports_an_mp4() {
        let _ges = init();
        let mut e = Engine::new();
        let mut m = Model::new();
        let v = m.add_source(e.probe(&media("sample.mp4")).unwrap());
        let a = m.add_source(e.probe(&media("sample.mp3")).unwrap());
        let first = m.append(v).unwrap();
        m.append(v).unwrap();
        m.append(a).unwrap();
        m.ungroup(&[first]).unwrap();
        m.delete_range(SECOND / 2, SECOND).unwrap(); // 3.5 s left

        let out = std::env::temp_dir().join(format!("vidcut-test-{}.mp4", std::process::id()));
        let export = Export::start(&m, &out).unwrap();
        let bus = export.pipeline().bus().unwrap();
        let msg = bus
            .timed_pop_filtered(
                gst::ClockTime::from_seconds(60),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            )
            .expect("export finished in time");
        if let gst::MessageView::Error(err) = msg.view() {
            panic!("export failed: {} {:?}", err.error(), err.debug());
        }
        drop(export);

        let written = Engine::new().probe(&out).unwrap();
        std::fs::remove_file(&out).ok();
        assert!(written.has_video && written.has_audio);
        assert!(near(written.duration, m.duration()), "{}", written.duration);
        let f = written.video.unwrap();
        assert_eq!((f.width, f.height, f.fps_n, f.fps_d), (160, 120, 25, 1));
    }

    /// A running export must be using the quality we chose, not what the
    /// encoders do when nobody tells them anything (a blurry 2048 kbit/s).
    #[test]
    fn export_uses_the_chosen_quality() {
        let _ges = init();
        let mut m = Model::new();
        let v = m.add_source(Engine::new().probe(&media("sample.mp4")).unwrap());
        m.append(v).unwrap();
        let out = std::env::temp_dir().join(format!("vidcut-quality-{}.mp4", std::process::id()));
        let export = Export::start(&m, &out).unwrap();

        // Ask the encoders inside the running export for their settings.
        let encoder = |names: &[&str]| {
            export
                .pipeline()
                .iterate_recurse()
                .into_iter()
                .flatten()
                .find(|e| e.factory().is_some_and(|f| names.contains(&f.name().as_str())))
                .expect("the export has an encoder")
        };
        let setting = |encoder: &gst::Element, name: &str| {
            let value = encoder.property_value(name);
            value.serialize().unwrap().to_string()
        };
        let picture = encoder(H264_ENCODERS);
        let sound = encoder(AAC_ENCODERS);

        // The quality number only exists in x264enc, the one we try first.
        if picture.factory().unwrap().name() == "x264enc" {
            assert_eq!(setting(&picture, "pass"), "qual");
            assert_eq!(setting(&picture, "quantizer"), "23");
            // The upper limit, high enough not to hold the quality back.
            assert_eq!(setting(&picture, "bitrate"), "50000");
            assert_eq!(setting(&picture, "speed-preset"), "faster");
        }
        assert_eq!(setting(&sound, "bitrate"), "192000");

        drop(export);
        std::fs::remove_file(&out).ok();
    }

    /// A phone stores an upright video on its side, with a note to turn it.
    /// The finished video must be upright too, without black bars.
    #[test]
    fn upright_phone_video_stays_upright() {
        let _ges = init();
        let mut m = Model::new();
        let phone = Engine::new().probe(&media("turned.mp4")).unwrap(); // stored as 160 x 96
        let f = phone.video.unwrap();
        assert_eq!((f.width, f.height), (96, 160), "when opened");
        let phone = m.add_source(phone);
        m.append(phone).unwrap();

        let f = export_to_temp(&m, "upright").video.unwrap();
        assert_eq!((f.width, f.height), (96, 160), "when exported");

        // The test video's lowest stripe blinks, from edge to edge. With black
        // bars around the picture, the corners would always be dark.
        let corners = export_and_look(&m, "upright-corners", |buf, stride, w, h| {
            [4, w - 5].map(|x| buf[(h - 5) * stride + x] > 128)
        });
        assert!(corners.contains(&[true, true]), "black bars");
    }

    /// Many TVs, phones and browsers only play the colour format 4:2:0.
    /// Every kind of edit must be exported that way.
    #[test]
    fn every_export_has_colours_that_play_everywhere() {
        use crate::model::Side;
        let _ges = init();
        type Edit = fn(&mut Model, u64);
        let edits: [(&str, Edit); 7] = [
            ("plain", |_, _| {}),
            ("fade", |m, id| {
                m.set_transition(&[id], Side::Start, Some("fade")).unwrap()
            }),
            ("wipe", |m, id| {
                m.set_transition(&[id], Side::End, Some("wipe")).unwrap()
            }),
            ("look", |m, id| m.set_look(&[id], Some("sepia")).unwrap()),
            ("box", |m, _| {
                m.add_box(CoverBox {
                    id: 0,
                    x: 0.2,
                    y: 0.2,
                    w: 0.3,
                    h: 0.3,
                    color: 0xffffff,
                    round: false,
                    start: 0,
                    end: Some(SECOND),
                    keys: Vec::new(),
                })
                .unwrap();
            }),
            ("title", |m, _| {
                m.add_title(Title {
                    text: "Hello".into(),
                    duration: SECOND,
                    ..Default::default()
                })
                .unwrap();
            }),
            ("photo", |m, _| {
                let photo = Engine::new().probe(&media("wide.jpg")).unwrap();
                let photo = m.add_source(photo);
                m.append(photo).unwrap();
            }),
        ];
        let mut wrong = Vec::new();
        for (name, edit) in edits {
            let mut m = Model::new();
            let v = m.add_source(Engine::new().probe(&media("sample.mp4")).unwrap());
            let id = m.append(v).unwrap();
            edit(&mut m, id);
            let colours = exported_colours(&m, name);
            if colours != "4:2:0" {
                wrong.push(format!("{name}: {colours}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
    }

    /// The colour format of an export, such as "4:2:0".
    fn exported_colours(m: &Model, tag: &str) -> String {
        let out = std::env::temp_dir().join(format!("vidcut-c-{tag}-{}.mp4", std::process::id()));
        let export = Export::start(m, &out).unwrap();
        let msg = export
            .pipeline()
            .bus()
            .unwrap()
            .timed_pop_filtered(
                gst::ClockTime::from_seconds(60),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            )
            .expect("export finished in time");
        assert!(matches!(msg.view(), gst::MessageView::Eos(_)), "{msg:?}");
        drop(export);
        let uri = gst::glib::filename_to_uri(&out, None).unwrap();
        let asset = ges::UriClipAsset::request_sync(&uri).unwrap();
        let caps = asset.info().video_streams()[0].caps().unwrap();
        std::fs::remove_file(&out).ok();
        let colours = caps.structure(0).unwrap().get::<String>("chroma-format");
        colours.unwrap_or_else(|_| format!("unknown: {caps}"))
    }

    #[test]
    fn export_of_empty_project_is_refused() {
        let _ges = init();
        let out = std::env::temp_dir().join("vidcut-never.mp4");
        assert!(Export::start(&Model::new(), &out).is_err());
        assert!(!out.exists());
    }

    #[test]
    fn probes_pictures() {
        let _ges = init();
        let mut e = Engine::new();
        for (name, w, h) in [
            ("tall.png", 200, 300),
            ("wide.jpg", 320, 180),
            ("small.webp", 160, 120),
        ] {
            let p = e.probe(&media(name)).unwrap();
            assert!(p.image && p.has_video && !p.has_audio, "{name}");
            let f = p.video.unwrap();
            assert_eq!((f.width, f.height), (w, h), "{name}");
        }
        assert!(!e.probe(&media("sample.mp4")).unwrap().image);
    }

    fn export_to_temp(m: &Model, tag: &str) -> Source {
        let out = std::env::temp_dir().join(format!("vidcut-{tag}-{}.mp4", std::process::id()));
        let export = Export::start(m, &out).unwrap();
        let bus = export.pipeline().bus().unwrap();
        let msg = bus
            .timed_pop_filtered(
                gst::ClockTime::from_seconds(60),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            )
            .expect("export finished in time");
        if let gst::MessageView::Error(err) = msg.view() {
            panic!("export failed: {} {:?}", err.error(), err.debug());
        }
        drop(export);
        let written = Engine::new().probe(&out).unwrap();
        if std::env::var_os("VIDCUT_KEEP_EXPORTS").is_none() {
            std::fs::remove_file(&out).ok();
        }
        written
    }

    #[test]
    fn exports_pictures_with_video() {
        let _ges = init();
        let mut e = Engine::new();
        let mut m = Model::new();
        let png = m.add_source(e.probe(&media("tall.png")).unwrap());
        let v = m.add_source(e.probe(&media("sample.mp4")).unwrap());
        let webp = m.add_source(e.probe(&media("small.webp")).unwrap());
        let pic = m.append(png).unwrap();
        m.append(v).unwrap();
        m.append(webp).unwrap();
        m.set_image_length(pic, SECOND).unwrap(); // 1 + 2 + 5 s
        let written = export_to_temp(&m, "pictures");
        assert!(near(written.duration, 8 * SECOND), "{}", written.duration);
        let f = written.video.unwrap();
        assert_eq!(
            (f.width, f.height),
            (160, 120),
            "size of the video, not the pictures"
        );
    }

    #[test]
    fn exports_pictures_only() {
        let _ges = init();
        let mut e = Engine::new();
        let mut m = Model::new();
        let jpg = m.add_source(e.probe(&media("wide.jpg")).unwrap());
        let pic = m.append(jpg).unwrap();
        m.set_image_length(pic, 2 * SECOND).unwrap();
        let written = export_to_temp(&m, "jpg");
        assert!(near(written.duration, 2 * SECOND));
        let f = written.video.unwrap();
        assert_eq!((f.width, f.height, f.fps_n), (320, 180, 30));
    }

    #[test]
    fn speed_changes_play_and_export() {
        let _ges = init();
        let mut e = Engine::new();
        let mut m = Model::new();
        let v = m.add_source(e.probe(&media("sample.mp4")).unwrap()); // 2 s
        let a = m.add_source(e.probe(&media("sample.mp3")).unwrap()); // 3 s
        let fast = m.append(v).unwrap();
        let slow = m.append(v).unwrap();
        let song = m.append(a).unwrap();
        m.set_speed(&[fast], 2.0).unwrap(); // 1 s
        m.set_speed(&[slow], 0.5).unwrap(); // 4 s
        m.set_speed(&[song], 1.5).unwrap(); // 2 s
        e.sync(&m).unwrap();
        assert!(
            near(e.timeline().duration().nseconds(), 5 * SECOND),
            "{}",
            e.timeline().duration()
        );
        let written = export_to_temp(&m, "speed");
        assert!(near(written.duration, 5 * SECOND), "{}", written.duration);
        assert!(written.has_video && written.has_audio);
    }

    /// Runs `look` on every frame of a video file, in grey: (pixels, row
    /// length, width, height).
    fn look_at_frames<T>(path: &Path, look: impl Fn(&[u8], usize, usize, usize) -> T) -> Vec<T> {
        use gst_app::AppSink;
        let uri = gst::glib::filename_to_uri(path, None).unwrap();
        let pipeline = gst::parse::launch(&format!(
            "uridecodebin uri={uri} caps=video/x-raw ! videoconvert ! \
             video/x-raw,format=GRAY8 ! appsink name=s sync=false"
        ))
        .unwrap()
        .downcast::<gst::Bin>()
        .unwrap();
        let sink = pipeline
            .by_name("s")
            .unwrap()
            .downcast::<AppSink>()
            .unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        let mut out = Vec::new();
        while let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_seconds(10)) {
            let st = sample.caps().unwrap().structure(0).unwrap().to_owned();
            let w = st.get::<i32>("width").unwrap() as usize;
            let h = st.get::<i32>("height").unwrap() as usize;
            let buf = sample.buffer().unwrap().map_readable().unwrap();
            out.push(look(&buf, w.div_ceil(4) * 4, w, h));
        }
        pipeline.set_state(gst::State::Null).unwrap();
        out
    }

    /// The number drawn on each frame of tests/media/counter.mp4 (10 black
    /// or white bars, one bit each), for every frame of a video file.
    fn frame_numbers(path: &Path) -> Vec<u32> {
        look_at_frames(path, |buf, stride, w, h| {
            let row = &buf[(h / 2) * stride..];
            (0..10)
                .filter(|bit| row[bit * w / 10 + w / 20] > 128)
                .map(|bit| 1 << bit)
                .sum()
        })
    }

    /// Checks that an export has `want` frames. Some GStreamer versions (seen
    /// with 1.28) show the last picture once more at the very end; that one
    /// repeat is allowed and dropped. An extra frame anywhere else still fails.
    fn check_frame_count(frames: &mut Vec<u32>, want: usize) {
        if frames.len() == want + 1 && frames[want] == frames[want - 1] {
            frames.pop();
        }
        assert_eq!(frames.len(), want, "number of frames: {frames:?}");
    }

    #[test]
    fn sped_up_middle_section_plays_smoothly() {
        let _ges = init();
        let mut e = Engine::new();
        let mut m = Model::new();
        let v = m.add_source(e.probe(&media("counter.mp4")).unwrap()); // 4 s, 30 fps
        m.append(v).unwrap();
        // 1-3 s at double speed: 0-1 s, then 1-2 s shows 1-3 s, then 2-3 s.
        m.set_speed_range(SECOND, 3 * SECOND, 2.0).unwrap();
        let out = std::env::temp_dir().join(format!("vidcut-smooth-{}.mp4", std::process::id()));
        let export = Export::start(&m, &out).unwrap();
        let msg = export
            .pipeline()
            .bus()
            .unwrap()
            .timed_pop_filtered(
                gst::ClockTime::from_seconds(60),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            )
            .expect("export finished in time");
        assert!(matches!(msg.view(), gst::MessageView::Eos(_)), "{msg:?}");
        drop(export);
        let mut frames = frame_numbers(&out);
        std::fs::remove_file(&out).ok();
        check_frame_count(&mut frames, 90); // 3 s at 30 frames a second
        // Allow a frame or two of rounding, but no freezing or jumping.
        let expected = |i: usize| match i {
            0..30 => i,
            30..60 => 30 + (i - 30) * 2,
            _ => 90 + (i - 60),
        };
        for (i, &n) in frames.iter().enumerate() {
            let want = expected(i) as i64;
            assert!(
                (n as i64 - want).abs() <= 2,
                "frame {i} shows picture {n}, expected {want}: {frames:?}"
            );
        }
    }

    #[test]
    fn volume_changes_play_and_export() {
        let _ges = init();
        let mut e = Engine::new();
        let mut m = Model::new();
        let song = m.add_source(e.probe(&media("sample.mp3")).unwrap()); // 3 s tone
        let video = m.add_source(e.probe(&media("sample.mp4")).unwrap()); // 2 s
        let a = m.append(song).unwrap();
        let v = m.append(video).unwrap();
        m.move_clips(&[v], 3 * SECOND as i64).unwrap(); // 3-5 s
        // Tone at half volume, the video's sound muted.
        m.set_volumes(&[(a, 0.5), (v, 0.0)]).unwrap();
        e.sync(&m).unwrap();
        let out = std::env::temp_dir().join(format!("vidcut-volume-{}.mp4", std::process::id()));
        let export = Export::start(&m, &out).unwrap();
        let msg = export
            .pipeline()
            .bus()
            .unwrap()
            .timed_pop_filtered(
                gst::ClockTime::from_seconds(60),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            )
            .expect("export finished in time");
        assert!(matches!(msg.view(), gst::MessageView::Eos(_)), "{msg:?}");
        drop(export);
        let before =
            waveform(&gst::glib::filename_to_uri(media("sample.mp3"), None).unwrap()).unwrap();
        let after = waveform(&gst::glib::filename_to_uri(&out, None).unwrap()).unwrap();
        std::fs::remove_file(&out).ok();
        let avg = |w: &[f32]| w.iter().map(|&r| r as f64).sum::<f64>() / w.len() as f64;
        // The middle of the tone, away from the ends.
        let ratio = avg(&after.rms[25..125]) / avg(&before.rms[25..125]);
        assert!((ratio - 0.5).abs() < 0.05, "half volume, got {ratio}");
        // The muted video sound is silent (the tone has ended by then).
        assert!(
            avg(&after.rms[170..240]) < 0.002,
            "{:?}",
            &after.rms[170..240]
        );
    }

    #[test]
    fn cover_boxes_hide_part_of_the_picture() {
        use crate::model::CoverBox;
        let _ges = init();
        let mut e = Engine::new();
        let mut m = Model::new();
        let v = m.add_source(e.probe(&media("counter.mp4")).unwrap()); // 4 s, 160x96
        m.append(v).unwrap();
        // White box over the left half from 1 s; a black one on top of its
        // top-left corner, for the whole video.
        let white = CoverBox {
            id: 0,
            x: 0.0,
            y: 0.0,
            w: 0.5,
            h: 1.0,
            color: 0xffffff,
            round: false,
            start: SECOND,
            end: None,
            keys: Vec::new(),
        };
        m.add_box(white.clone()).unwrap();
        m.add_box(CoverBox {
            w: 0.25,
            h: 0.5,
            color: 0x000000,
            round: false,
            start: 0,
            ..white
        })
        .unwrap();
        e.sync(&m).unwrap();
        let out = std::env::temp_dir().join(format!("vidcut-boxes-{}.mp4", std::process::id()));
        let export = Export::start(&m, &out).unwrap();
        let msg = export
            .pipeline()
            .bus()
            .unwrap()
            .timed_pop_filtered(
                gst::ClockTime::from_seconds(60),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            )
            .expect("export finished in time");
        assert!(matches!(msg.view(), gst::MessageView::Eos(_)), "{msg:?}");
        drop(export);
        let mut frames = frame_numbers(&out);
        std::fs::remove_file(&out).ok();
        check_frame_count(&mut frames, 120); // 4 s at 30 frames a second
        // frame_numbers reads 10 bars across the middle row: bars 0-4 are
        // the left half. Before 1 s the picture shows; after, the left half
        // is white (all five low bits set), the right half still counts.
        assert_eq!(frames[10], 10);
        for (i, &n) in frames.iter().enumerate().skip(31) {
            assert_eq!(n & 0b11111, 0b11111, "frame {i}: left half covered");
            assert_eq!(n >> 5, (i as u32) >> 5, "frame {i}: right half shows");
        }
    }

    #[test]
    fn moving_boxes_glide_and_hide() {
        use crate::model::{CoverBox, Rect};
        let _ges = init();
        let mut e = Engine::new();
        let mut m = Model::new();
        let v = m.add_source(e.probe(&media("counter.mp4")).unwrap()); // 4 s
        m.append(v).unwrap();
        let mut b = CoverBox {
            id: 0,
            x: 0.0,
            y: 0.0,
            w: 0.5,
            h: 1.0,
            color: 0xffffff,
            round: false,
            start: 0,
            end: None,
            keys: Vec::new(),
        };
        // Left half at 0 s, gliding to the right half at 3 s, gone from 3.5 s.
        b.place_at(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                w: 0.5,
                h: 1.0,
            },
        );
        b.place_at(
            3 * SECOND,
            Rect {
                x: 0.5,
                y: 0.0,
                w: 0.5,
                h: 1.0,
            },
        );
        b.show_from(3 * SECOND + SECOND / 2, false);
        m.add_box(b).unwrap();
        e.sync(&m).unwrap();
        let out = std::env::temp_dir().join(format!("vidcut-moving-{}.mp4", std::process::id()));
        let export = Export::start(&m, &out).unwrap();
        let msg = export
            .pipeline()
            .bus()
            .unwrap()
            .timed_pop_filtered(
                gst::ClockTime::from_seconds(60),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            )
            .expect("export finished in time");
        assert!(matches!(msg.view(), gst::MessageView::Eos(_)), "{msg:?}");
        drop(export);
        let f = frame_numbers(&out);
        std::fs::remove_file(&out).ok();
        // Start: bars 0-4 covered. Halfway (1.5 s): bars 3-6. At 3 s: bars 5-9.
        assert_eq!(f[2] & 0b11111, 0b11111, "{:010b}", f[2]);
        assert_eq!((f[45] >> 3) & 0b1111, 0b1111, "{:010b}", f[45]);
        assert_eq!(f[91] >> 5, 0b11111, "{:010b}", f[91]);
        // Hidden: the picture shows again.
        assert_eq!(f[110], 110);
    }

    /// Follows `rect` from `from` to the end.
    fn follow_all(m: &Model, rect: Rect, from: Ns) -> Followed {
        let f = Following::start(m, rect, from, m.duration()).unwrap();
        for _ in 0..600 {
            if let Some(result) = f.result() {
                return result.unwrap();
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("following took too long");
    }

    /// tests/media/pointer.mp4 (640 x 360, 3 s): a mouse pointer of 13 x 20
    /// rests on a page until frame 30, then goes 7 right and 2 down in each
    /// frame, off the page and onto a button, until frame 75.
    #[test]
    fn a_box_follows_a_mouse_pointer() {
        let _ges = init();
        let mut e = Engine::new();
        let mut m = Model::new();
        let v = m.add_source(e.probe(&media("pointer.mp4")).unwrap());
        m.append(v).unwrap();
        for from in [0, SECOND / 2] {
            let rect = Rect {
                x: 111.0 / 640.0,
                y: 92.0 / 360.0,
                w: 32.0 / 640.0,
                h: 36.0 / 360.0,
            };
            let found = follow_all(&m, rect, from);
            assert_eq!(found.lost, None);
            let mut b = CoverBox {
                id: 0,
                x: 0.0,
                y: 0.0,
                w: 0.1,
                h: 0.1,
                color: 0,
                round: false,
                start: from,
                end: None,
                keys: Vec::new(),
            };
            b.follow(found.keys, None);
            for i in from * 30 / SECOND..90 {
                let n = i.clamp(30, 75) as f64 - 30.0;
                let (x, y) = (120.0 + n * 7.0, 100.0 + n * 2.0);
                let r = b.rect_at(i * SECOND / 30);
                let (left, top) = (r.x * 640.0, r.y * 360.0);
                let covers = left <= x + 1.0
                    && top <= y + 1.0
                    && left + r.w * 640.0 >= x + 12.0
                    && top + r.h * 360.0 >= y + 19.0;
                assert!(covers, "frame {i}: pointer at {x},{y}, box {left},{top}");
            }
        }
    }

    /// tests/media/moving.mp4 (320 x 180, 4 s): a 40 x 24 pattern swings
    /// about on a grey background, slides partly out on the right, and jumps to
    /// another place at frame 95.
    #[test]
    fn a_box_follows_and_hides_a_moving_thing() {
        let _ges = init();
        let mut e = Engine::new();
        let mut m = Model::new();
        let v = m.add_source(e.probe(&media("moving.mp4")).unwrap());
        m.append(v).unwrap();
        // Also through a cut and a speed change, and not from the start.
        m.delete_range(SECOND / 2, SECOND).unwrap();
        m.set_speed_range(SECOND, 3 * SECOND / 2, 0.5).unwrap();
        // A box in the way must not be seen by the tracker.
        let still = CoverBox {
            id: 0,
            x: 0.0,
            y: 0.0,
            w: 1.0,
            h: 1.0,
            color: 0,
            round: false,
            start: 0,
            end: None,
            keys: Vec::new(),
        };
        let blind = m.add_box(still.clone()).unwrap();
        // At frame 6 the pattern is at (193, 108).
        let from = 6 * SECOND / 30;
        let rect = Rect {
            x: 190.0 / 320.0,
            y: 105.0 / 180.0,
            w: 46.0 / 320.0,
            h: 30.0 / 180.0,
        };
        let found = follow_all(&m, rect, from + 5_000_000);
        assert_eq!(found.lost, None);
        m.delete_box(blind).unwrap();
        // Everything that isn't background is dark or bright.
        let bright_or_dark = |buf: &[u8], stride: usize, w: usize, h: usize| {
            (0..h)
                .flat_map(|y| &buf[y * stride..][..w])
                .filter(|&&v| !(85..=170).contains(&v))
                .count()
        };
        let look = |m: &Model, tag| export_and_look(m, tag, bright_or_dark);
        let bare = look(&m, "bare");
        eprintln!("BARE {bare:?}");
        assert!(bare.iter().all(|&n| n > 100), "{bare:?}");
        let mut b = CoverBox {
            color: 0x808080,
            start: from,
            ..still
        };
        b.follow(found.keys, None);
        m.add_box(b).unwrap();
        let covered = look(&m, "followed");
        assert!(covered.len() > 100);
        assert!(covered[..6].iter().all(|&n| n > 100), "not covered yet");
        assert!(covered[6..].iter().all(|&n| n == 0), "{covered:?}");
    }

    /// The last frames of a slowed-down piece used to be black under a box.
    #[test]
    fn slow_pieces_show_to_their_end_under_a_box() {
        let _ges = init();
        for speed in [0.25, 0.8] {
            let mut e = Engine::new();
            let mut m = Model::new();
            let v = m.add_source(e.probe(&media("moving.mp4")).unwrap());
            m.append(v).unwrap();
            m.set_speed_range(SECOND, 2 * SECOND, speed).unwrap();
            m.add_box(CoverBox {
                id: 0,
                x: 0.0,
                y: 0.0,
                w: 0.1,
                h: 0.1,
                color: 0x808080,
                round: false,
                start: 0,
                end: None,
                keys: Vec::new(),
            })
            .unwrap();
            let dark = export_and_look(&m, "slow", |buf, stride, w, h| {
                let row = &buf[(h - 1) * stride..][..w]; // only background
                row.iter().filter(|&&v| v < 85).count()
            });
            assert!(dark.iter().all(|&n| n == 0), "speed {speed}: {dark:?}");
        }
    }

    #[test]
    fn round_boxes_leave_the_corners_free() {
        let _ges = init();
        let mut e = Engine::new();
        let mut m = Model::new();
        let v = m.add_source(e.probe(&media("moving.mp4")).unwrap());
        m.append(v).unwrap();
        let mut b = CoverBox {
            id: 0,
            x: 0.25,
            y: 0.0,
            w: 0.5,
            h: 1.0,
            color: 0xffffff,
            round: true,
            start: 0,
            end: None,
            keys: Vec::new(),
        };
        // Round boxes can move too: off to the right after 2 seconds.
        let r = b.base();
        b.place_at(0, r);
        b.place_at(2 * SECOND, r);
        b.place_at(3 * SECOND, Rect { x: 0.5, ..r });
        m.add_box(b).unwrap();
        let seen = export_and_look(&m, "round", |buf, stride, _, _| {
            let at = |x: usize, y: usize| buf[y * stride + x] > 200;
            // Middle, top and left of the oval; then its box's corners.
            (
                [(160, 90), (160, 6), (86, 90)].map(|(x, y)| at(x, y)),
                [(84, 4), (236, 4), (84, 176)].map(|(x, y)| at(x, y)),
            )
        });
        assert_eq!(seen[2], ([true; 3], [false; 3]));
        // Gone from the top and the left.
        assert_eq!(seen[100].0[1..], [false; 2]);
    }

    #[test]
    fn titles_are_drawn_over_the_video_at_the_right_time() {
        use crate::model::CoverBox;
        use crate::titles::Effect;
        let _ges = init();
        let mut e = Engine::new();
        let mut m = Model::new();
        let v = m.add_source(e.probe(&media("counter.mp4")).unwrap()); // 4 s, 160x96
        m.append(v).unwrap();
        // All black, so that only the title is seen.
        m.add_box(CoverBox {
            id: 0,
            x: 0.0,
            y: 0.0,
            w: 1.0,
            h: 1.0,
            color: 0,
            round: false,
            start: 0,
            end: None,
            keys: Vec::new(),
        })
        .unwrap();
        let id = m
            .add_title(Title {
                text: "MMMMMMMM".into(), // typed at 0.08 s a letter
                effect: Effect::Typewriter,
                size: 0.2,
                y: 0.75,
                edge: false,
                start: 0,
                duration: 2 * SECOND,
                ..Default::default()
            })
            .unwrap();
        e.sync(&m).unwrap();
        // Moved after it was placed: 1 s to 3 s.
        m.move_title(id, SECOND as i64).unwrap();
        e.sync(&m).unwrap();
        assert_eq!(e.title_clips[&id].clip.start().nseconds(), SECOND);
        // A second one at the same time, in the top half.
        m.add_title(Title {
            text: "MMM".into(),
            effect: Effect::Plain,
            size: 0.2,
            y: 0.2,
            start: 2 * SECOND,
            duration: 10 * SECOND, // past the end of the video
            ..Default::default()
        })
        .unwrap();
        e.sync(&m).unwrap();
        assert!(near(e.timeline().duration().nseconds(), 4 * SECOND));

        let out = std::env::temp_dir().join(format!("vidcut-titles-{}.mp4", std::process::id()));
        let export = Export::start(&m, &out).unwrap();
        let msg = export
            .pipeline()
            .bus()
            .unwrap()
            .timed_pop_filtered(
                gst::ClockTime::from_seconds(60),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            )
            .expect("export finished in time");
        assert!(matches!(msg.view(), gst::MessageView::Eos(_)), "{msg:?}");
        drop(export);
        // Bright pixels in the top and bottom half of each frame.
        let f = look_at_frames(&out, |buf, stride, w, h| {
            let count = |rows: std::ops::Range<usize>| {
                rows.flat_map(|y| &buf[y * stride..y * stride + w])
                    .filter(|&&p| p > 120)
                    .count()
            };
            (count(0..h / 2), count(h / 2..h))
        });
        std::fs::remove_file(&out).ok();
        assert_eq!((f[28].1, f[92].1), (0, 0), "before and after");
        let all = f[70].1;
        assert!(all > 300, "{all}");
        // 0.2 s in: 3 of 8 letters.
        assert!(f[36].1 > all / 5 && f[36].1 < all * 3 / 5, "{:?}", f[36]);
        assert_eq!(f[58].0, 0);
        assert!(f[62].0 > 100 && f[118].0 > 100, "{:?} {:?}", f[62], f[118]);
    }

    /// Exports and measures: the average brightness of every frame, and the
    /// loudness of the sound (`BLOCKS_PER_SECOND`).
    fn export_and_measure(m: &Model, tag: &str) -> (Vec<f64>, Waveform) {
        let out = std::env::temp_dir().join(format!("vidcut-{tag}-{}.mp4", std::process::id()));
        let export = Export::start(m, &out).unwrap();
        let msg = export
            .pipeline()
            .bus()
            .unwrap()
            .timed_pop_filtered(
                gst::ClockTime::from_seconds(60),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            )
            .expect("export finished in time");
        assert!(matches!(msg.view(), gst::MessageView::Eos(_)), "{msg:?}");
        drop(export);
        let light = look_at_frames(&out, |buf, stride, w, h| {
            let sum: f64 = (0..h)
                .flat_map(|y| &buf[y * stride..y * stride + w])
                .map(|&p| p as f64)
                .sum();
            sum / (w * h) as f64
        });
        let sound = waveform(&gst::glib::filename_to_uri(&out, None).unwrap()).unwrap();
        std::fs::remove_file(&out).ok();
        (light, sound)
    }

    /// The second clip is almost silent, so the sound must drop exactly where
    /// the picture changes clips: at 2 seconds.
    #[test]
    fn exported_sound_is_in_step_with_the_picture() {
        let _ges = init();
        let mut e = Engine::new();
        let mut m = Model::new();
        let v = m.add_source(e.probe(&media("sample.mp4")).unwrap()); // 2 s
        m.append(v).unwrap();
        let second = m.append(v).unwrap();
        m.set_volumes(&[(second, 0.01)]).unwrap();
        let loud = export_and_measure(&m, "in-step").1.rms;
        let full = loud[50];
        let drop = (50..loud.len()).find(|&b| loud[b] < full / 2.0).unwrap();
        let late = drop as f64 / BLOCKS_PER_SECOND as f64 - 2.0;
        assert!(late.abs() < 0.021, "the sound is {late} s late");
        // The very start isn't lost either.
        assert!(loud[2] > full * 0.8, "{} of {full}", loud[2]);
    }

    /// Fades must land at the right moment on any piece of a file and at
    /// any speed, on picture and sound alike, with music alongside.
    #[test]
    fn fades_follow_the_clip_at_any_speed() {
        use crate::model::Side;
        let _ges = init();
        let mut e = Engine::new();
        for speed in [1.0, 0.5, 2.0] {
            let mut m = Model::new();
            let v = m.add_source(e.probe(&media("sample.mp4")).unwrap()); // 2 s, 25 fps
            m.append(v).unwrap();
            let id = m.append(v).unwrap();
            // The second clip starts in the middle of the file: 2-3 s, from 1 s.
            m.delete_range(2 * SECOND, 3 * SECOND).unwrap();
            if speed != 1.0 {
                m.set_speed(&[id], speed).unwrap();
            }
            let len = m.clip(id).unwrap().duration;
            let plain = export_and_measure(&m, "plain");
            m.set_transition(&[id], Side::Start, Some("fade")).unwrap();
            m.set_transition(&[id], Side::End, Some("fade")).unwrap();
            m.set_transition_lens(&[id], len / 2, len / 2).unwrap();
            e.sync(&m).unwrap();
            assert!(near(e.timeline().duration().nseconds(), m.duration()));
            let faded = export_and_measure(&m, "faded");
            // How much is left, at a share of the way through the clip.
            let at = |share: f64| {
                let t = 2.0 + len as f64 / 1e9 * share;
                let (f, b) = ((t * 25.0) as usize, (t * BLOCKS_PER_SECOND as f64) as usize);
                let light = (faded.0[f] - 16.0) / (plain.0[f] - 16.0);
                let loud = |w: &Waveform| w.rms[b - 1..=b + 1].iter().sum::<f32>() as f64;
                (light, loud(&faded.1) / loud(&plain.1))
            };
            for (share, want) in [(0.25, 0.5), (0.5, 1.0), (0.75, 0.5)] {
                let (light, sound) = at(share);
                assert!(
                    (light - want).abs() < 0.2,
                    "{speed}x at {share}: light {light}"
                );
                assert!(
                    (sound - want).abs() < 0.2,
                    "{speed}x at {share}: sound {sound}"
                );
            }
            let last = faded.0.len() - 1;
            assert!(
                faded.0[50] < 30.0 && faded.0[last] < 30.0,
                "{speed}: black ends"
            );
            assert!(
                (faded.0[25] - plain.0[25]).abs() < 2.0,
                "first clip untouched"
            );
        }
    }

    /// Exports `m` and runs `look` on every frame (see `look_at_frames`).
    fn export_and_look<T>(
        m: &Model,
        tag: &str,
        look: impl Fn(&[u8], usize, usize, usize) -> T,
    ) -> Vec<T> {
        let out = std::env::temp_dir().join(format!("vidcut-{tag}-{}.mp4", std::process::id()));
        let export = Export::start(m, &out).unwrap();
        let msg = export
            .pipeline()
            .bus()
            .unwrap()
            .timed_pop_filtered(
                gst::ClockTime::from_seconds(60),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            )
            .expect("export finished in time");
        assert!(matches!(msg.view(), gst::MessageView::Eos(_)), "{msg:?}");
        drop(export);
        let seen = look_at_frames(&out, look);
        std::fs::remove_file(&out).ok();
        seen
    }

    /// The bottom right quarter of the counter shows its bars 5 to 9, each
    /// twice as wide, at the right moments and at any speed.
    #[test]
    fn a_cropped_part_fills_the_screen() {
        let _ges = init();
        let mut e = Engine::new();
        for speed in [1.0, 2.0] {
            let mut m = Model::new();
            let v = m.add_source(e.probe(&media("counter.mp4")).unwrap()); // 4 s, 30 fps
            let id = m.append(v).unwrap();
            m.delete_range(0, SECOND).unwrap(); // starts in the middle of the file
            let quarter = Rect {
                x: 0.5,
                y: 0.5,
                w: 0.5,
                h: 0.5,
            };
            m.set_crop(&[id], Some(quarter)).unwrap();
            if speed != 1.0 {
                m.set_speed(&[id], speed).unwrap();
            }
            e.sync(&m).unwrap();
            let bars = export_and_look(&m, "crop", |buf, stride, w, h| {
                let bar = |y: usize, i: usize| buf[y * stride + i * w / 10 + w / 20] > 128;
                let row = |y| (0..10).map(|i| bar(y, i)).collect::<Vec<_>>();
                // The same from top to bottom: no black edges.
                assert_eq!(row(2), row(h - 3));
                row(h / 2)
            });
            for (i, seen) in bars.iter().enumerate() {
                let n = 30 + (i as f64 * speed) as usize;
                // (Not right at a change: a frame of rounding is allowed.)
                if n % 32 < 3 || n % 32 > 29 {
                    continue;
                }
                let want: Vec<bool> = (0..10).map(|b| n >> (5 + b / 2) & 1 == 1).collect();
                assert_eq!(*seen, want, "{speed}x, frame {i}");
            }
        }
    }

    /// A tall photo and a phone's video (stored on its side) in a wide video
    /// lose their black bars, and transitions use the whole screen.
    #[test]
    fn crop_removes_black_bars() {
        use crate::model::Side;
        let _ges = init();
        let mut e = Engine::new();
        let mut m = Model::new();
        let wide = m.add_source(e.probe(&media("counter.mp4")).unwrap()); // 160 x 96, 4 s
        m.append(wide).unwrap();
        let photo = m.add_source(e.probe(&media("tall.png")).unwrap());
        let photo = m.append(photo).unwrap(); // 4-9 s
        let phone = m.add_source(e.probe(&media("turned.mp4")).unwrap());
        let phone = m.append(phone).unwrap(); // 9-10 s
        // Is there any light at the left edge, in the middle, at the right?
        let look = |buf: &[u8], stride: usize, w: usize, h: usize| {
            [4, w / 2, w - 5].map(|x| (0..h).any(|y| buf[y * stride + x] > 40))
        };
        let (in_photo, in_phone) = (6 * 30, 9 * 30 + 15);
        let plain = export_and_look(&m, "bars", look);
        assert_eq!(plain[in_photo], [false, true, false]);
        assert_eq!(plain[in_phone], [false, true, false]);
        let whole = Rect {
            x: 0.0,
            y: 0.0,
            w: 1.0,
            h: 1.0,
        };
        m.set_crop(&[photo, phone], Some(whole)).unwrap();
        m.set_transition(&[photo], Side::End, Some("wipe")).unwrap();
        m.set_transition_lens(&[photo], SECOND, SECOND).unwrap();
        let filled = export_and_look(&m, "no-bars", look);
        assert_eq!(filled[in_photo], [true; 3]);
        assert_eq!(filled[in_phone], [true; 3]);
        assert_eq!(filled[8 * 30 + 8], [false, true, true], "wiping");
    }

    #[test]
    fn stills_of_videos_and_photos() {
        let _ges = init();
        let read = |name: &str, t: Ns| {
            let uri = gst::glib::filename_to_uri(media(name), None).unwrap();
            still(&uri, t).unwrap_or_else(|e| panic!("{name}: {e}"))
        };
        let size = |s: &Still| (s.width, s.height);
        assert_eq!(size(&read("tall.png", 0)), (200, 300));
        assert_eq!(size(&read("wide.jpg", 0)), (320, 180));
        assert_eq!(size(&read("deep.png", 0)), (60, 40), "16-bit colours");
        assert_eq!(size(&read("turned.mp4", 0)), (96, 160), "upright");
        // Frame 100 of the counter: bars 2, 5 and 6.
        let s = read("counter.mp4", 100 * SECOND / 30 + SECOND / 60);
        let row = &s.data[(s.height / 2 * s.stride) as usize..];
        let n: u32 = (0..10)
            .filter(|bit| row[(bit * s.width / 10 + s.width / 20) as usize * 4] > 128)
            .map(|bit| 1 << bit)
            .sum();
        assert!((99..=101).contains(&n), "{n}");
        // Past the end: some picture is better than none.
        assert_eq!(size(&read("counter.mp4", 60 * SECOND)), (160, 96));
        assert!(still("file:///no/such/file.mp4", 0).is_err());
    }

    #[test]
    fn looks_and_transitions_work_on_pictures_and_music() {
        use crate::model::Side;
        let _ges = init();
        let mut e = Engine::new();
        let mut m = Model::new();
        let song = m.add_source(e.probe(&media("sample.mp3")).unwrap()); // 3 s
        let song = m.append(song).unwrap();
        let mut ids = Vec::new();
        for name in ["wide.jpg", "tall.png", "small.webp"] {
            let p = m.add_source(e.probe(&media(name)).unwrap());
            let id = m.append(p).unwrap();
            m.set_image_length(id, SECOND).unwrap();
            ids.push(id);
        }
        let plain = export_and_measure(&m, "pictures-plain");
        m.set_look(&ids, Some("faded")).unwrap();
        m.set_transition(&ids, Side::End, Some("circle")).unwrap();
        m.set_transition_lens(&ids, SECOND, SECOND / 2).unwrap();
        m.set_transition(&[song], Side::End, Some("fade")).unwrap();
        m.set_transition_lens(&[song], SECOND, 2 * SECOND).unwrap();
        let done = export_and_measure(&m, "pictures-done");
        for i in 0..3 {
            let (middle, end) = (i * 30 + 10, i * 30 + 29);
            assert!((done.0[middle] - plain.0[middle]).abs() > 1.0, "{i}: look");
            assert!(done.0[end] < 20.0, "{i}: {}", done.0[end]);
        }
        let loud = |b: usize| done.1.rms[b] / plain.1.rms[b];
        assert!((loud(25) - 1.0).abs() < 0.1);
        assert!((loud(100) - 0.5).abs() < 0.1, "{}", loud(100));
    }

    /// Speeding up the piece that runs to the end of the file (or the whole
    /// file) used to be refused at about half of all places to cut.
    #[test]
    fn the_last_piece_of_a_file_can_change_speed() {
        let _ges = init();
        let mut e = Engine::new();
        let source = e.probe(&media("sample.mp4")).unwrap();
        for (i, speed) in [2.0, 1.5, 0.5, 0.7, 1.33, 3.3, 10.0]
            .into_iter()
            .cycle()
            .take(35)
            .enumerate()
        {
            let mut m = Model::new();
            let v = m.add_source(source.clone());
            let mut id = m.append(v).unwrap();
            if i >= 7 {
                id = m.split(&[], SECOND + i as Ns * 1_234_567).unwrap()[0];
            }
            m.set_speed(&[id], speed).unwrap();
            let done = Engine::new().sync(&m);
            assert!(done.is_ok(), "piece {i} at {speed}x: {done:?}");
        }
    }

    /// A WAV file with "talking" (a tone in syllables) in part of it.
    fn talking_file(secs: usize, talk: std::ops::Range<f64>) -> PathBuf {
        const RATE: usize = 16000;
        let mut data = Vec::new();
        for i in 0..secs * RATE {
            let t = i as f64 / RATE as f64;
            let syllable = (t * 4.0 * std::f64::consts::PI).sin().abs();
            let v = if talk.contains(&t) {
                0.3 * syllable
            } else {
                0.0
            };
            let v = v * (t * 2000.0 * std::f64::consts::PI).sin();
            data.extend(((v * 32767.0) as i16).to_le_bytes());
        }
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + data.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend([1u8, 0, 1, 0]); // PCM, one channel
        wav.extend((RATE as u32).to_le_bytes());
        wav.extend((RATE as u32 * 2).to_le_bytes());
        wav.extend([2u8, 0, 16, 0]);
        wav.extend(b"data");
        wav.extend((data.len() as u32).to_le_bytes());
        wav.extend(data);
        let path = std::env::temp_dir().join(format!("vidcut-talk-{}.wav", std::process::id()));
        std::fs::write(&path, wav).unwrap();
        path
    }

    /// Music (from the middle of its file, at any speed) goes down exactly
    /// while someone talks, and follows when the talking moves.
    #[test]
    fn music_goes_down_under_speech() {
        use crate::model::Side;
        let _ges = init();
        let mut e = Engine::new();
        let talk = talking_file(6, 4.0..6.0);
        for speed in [0.2, 0.4] {
            let mut m = Model::new();
            let song = m.add_source(e.probe(&media("sample.mp3")).unwrap()); // 3 s tone
            let voice = m.add_source(e.probe(&talk).unwrap());
            let wave = waveform(&m.sources[voice].uri).unwrap();
            // The music is the tone from 0.3 s on, slowed down to last. The
            // talking is so quiet that only the music is measured.
            let length = (11 * SECOND).min((2.6e9 / speed) as Ns);
            let mut file = m.to_file();
            file.clips = serde_json::from_value(serde_json::json!([
                {"id": 1, "source": song, "lane": "Music", "linked": false, "start": 0,
                 "inpoint": 300_000_000, "duration": length, "speed": speed},
                {"id": 2, "source": voice, "lane": "Audio", "linked": false, "start": 0,
                 "inpoint": 0, "duration": 6 * SECOND, "volume": 0.0001},
            ]))
            .unwrap();
            let mut m = Model::from_file(&file, m.sources.clone()).unwrap();
            m.set_speech(voice, speech::find(&wave));
            let plain = export_and_measure(&m, "music-plain").1;
            m.set_under_speech(&[1], Some(0.25)).unwrap();
            let check = |w: &Waveform, wanted: &[(f64, f64)]| {
                for &(t, want) in wanted {
                    let b = (t * BLOCKS_PER_SECOND as f64) as usize;
                    let loud = |w: &Waveform| w.rms[b - 2..=b + 2].iter().sum::<f32>() as f64;
                    let got = loud(w) / loud(&plain);
                    assert!(
                        (got - want).abs() < 0.08,
                        "{speed}x at {t}: {got}, not {want}"
                    );
                }
            };
            // Talking at 4-6 s.
            let low = export_and_measure(&m, "music-low").1;
            check(&low, &[(1.0, 1.0), (3.4, 1.0), (4.2, 0.25), (6.2, 0.25)]);
            if speed == 0.2 {
                check(&low, &[(7.8, 1.0), (10.0, 1.0)]);
            }
            // When the talking moves, the preview's music is changed in
            // place, not built again.
            e.sync(&m).unwrap();
            let before = e.placed[&1].1.clone();
            m.move_clips(&[2], SECOND as i64).unwrap();
            e.sync(&m).unwrap();
            assert!(e.placed[&1].1 == before);
            let music = m.clip(1).unwrap();
            let gains = m.music_gains(music);
            assert_eq!(
                e.curves[&1].points,
                speech::volume_curve(music, gains.as_ref())
            );
            // Together with a fade out: talking at 5-7 s, fading at 5-11 s.
            if speed == 0.2 {
                m.set_transition(&[1], Side::End, Some("fade")).unwrap();
                m.set_transition_lens(&[1], SECOND, 6 * SECOND).unwrap();
                let both = export_and_measure(&m, "music-fade").1;
                check(
                    &both,
                    &[(4.4, 1.0), (5.2, 0.24), (6.8, 0.175), (9.0, 0.333)],
                );
            }
        }
        std::fs::remove_file(&talk).ok();
    }

    fn freeze(m: &mut Model, t: Ns, len: Ns) -> u64 {
        let (id, place) = m.freeze_at(t).unwrap();
        let uri = m.sources[m.clip(id).unwrap().source].uri.clone();
        let picture = moment_of_picture(&uri, place).unwrap();
        m.freeze_frame(id, t, picture, len).unwrap()
    }

    fn counter_bars(buf: &[u8], stride: usize, w: usize, h: usize) -> i64 {
        let row = &buf[(h / 2) * stride..];
        (0..10)
            .filter(|bit| row[bit * w / 10 + w / 20] > 128)
            .map(|bit| 1 << bit)
            .sum()
    }

    #[test]
    fn finds_the_picture_to_freeze() {
        let _ges = init();
        let uri = gst::glib::filename_to_uri(media("counter.mp4"), None).unwrap();
        for i in [0, 1, 7, 50, 119] {
            // At the start of a picture, halfway, and just before the next.
            for into in [0, 16_000_000, 32_000_000] {
                let t = i * SECOND / 30 + into;
                let found = moment_of_picture(&uri, t).unwrap();
                let (a, b) = (i * SECOND / 30, (i + 1) * SECOND / 30);
                assert!(
                    a <= found && found + MOMENT <= b + 1,
                    "picture {i}+{into}: {found}"
                );
            }
        }
        // After the last picture: that one.
        let found = moment_of_picture(&uri, 6 * SECOND).unwrap();
        assert!((119 * SECOND / 30..4 * SECOND).contains(&found), "{found}");
        assert!(moment_of_picture("file:///nothing.mp4", 0).is_err());
    }

    #[test]
    fn freeze_frame_holds_exactly_one_picture() {
        let _ges = init();
        let mut e = Engine::new();
        let mut m = Model::new();
        let v = m.add_source(e.probe(&media("counter.mp4")).unwrap()); // 4 s, 30 fps
        m.append(v).unwrap();
        freeze(&mut m, 2 * SECOND, 3 * SECOND);
        let end = m.duration();
        freeze(&mut m, end, SECOND);
        let mut frames: Vec<u32> = export_and_look(&m, "freeze", counter_bars)
            .into_iter()
            .map(|n| n as u32)
            .collect();
        check_frame_count(&mut frames, 240); // 2 + 3 + 2 + 1 s
        for (i, &n) in frames.iter().enumerate() {
            let want = match i {
                0..60 => i,
                60..150 => 60,
                150..210 => i - 90,
                _ => 119,
            };
            let near = if (60..150).contains(&i) || i >= 210 {
                0
            } else {
                1
            };
            assert!(
                (n as i64 - want as i64).abs() <= near,
                "frame {i} shows picture {n}, expected {want}: {frames:?}"
            );
        }
    }

    #[test]
    fn freeze_frame_of_a_sped_up_clip_is_silent_and_can_fade() {
        let _ges = init();
        let mut e = Engine::new();
        let mut m = Model::new();
        let v = m.add_source(e.probe(&media("counter.mp4")).unwrap());
        let id = m.append(v).unwrap();
        m.set_speed(&[id], 2.0).unwrap(); // 2 s
        let f = freeze(&mut m, SECOND, 2 * SECOND);
        m.set_transition(&[f], crate::model::Side::End, Some("fade"))
            .unwrap();
        let brightest = export_and_look(&m, "freeze-fade", |buf, stride, w, h| {
            (
                *buf[(h / 2) * stride..][..w].iter().max().unwrap(),
                counter_bars(buf, stride, w, h),
            )
        });
        for (i, &(light, n)) in brightest.iter().enumerate().take(90).skip(30) {
            match i {
                30..59 => assert_eq!(n, 60, "frame {i}"),
                // Half faded, then black.
                75 => assert!((90..170).contains(&light), "{light}"),
                89 => assert!(light < 30, "{light}"),
                _ => {}
            }
        }
        assert!(brightest[92].0 > 200, "the video goes on");

        let mut m = Model::new();
        let v = m.add_source(e.probe(&media("sample.mp4")).unwrap()); // 2 s
        m.append(v).unwrap();
        freeze(&mut m, SECOND, SECOND);
        let (_, sound) = export_and_measure(&m, "freeze-sound");
        let avg = |a: usize, b: usize| {
            let part = &sound.rms
                [a * BLOCKS_PER_SECOND as usize / 10..b * BLOCKS_PER_SECOND as usize / 10];
            part.iter().sum::<f32>() / part.len() as f32
        };
        let (before, during, after) = (avg(3, 8), avg(12, 18), avg(23, 28));
        assert!(before > 0.01 && after > 0.01, "{before} {after}");
        assert!(during < 0.002, "{during}");
    }

    /// What the preview shows after jumping to a moment, as when the red
    /// line is put there.
    #[test]
    fn preview_can_start_inside_a_freeze_frame() {
        let _ges = init();
        let mut e = Engine::new();
        let mut m = Model::new();
        let v = m.add_source(e.probe(&media("counter.mp4")).unwrap());
        m.append(v).unwrap();
        let f = freeze(&mut m, 2 * SECOND + 10_000_000, 3 * SECOND);
        m.set_transition(&[f], crate::model::Side::End, Some("fade"))
            .unwrap();
        e.sync(&m).unwrap();
        let bin = gst::parse::bin_from_description(
            "videoconvert ! video/x-raw,format=GRAY8 ! appsink name=sink sync=false max-buffers=2",
            true,
        )
        .unwrap();
        let sink = bin.by_name("sink").unwrap();
        let sink = sink.downcast::<gst_app::AppSink>().unwrap();
        let pipeline = ges::Pipeline::new();
        pipeline.set_timeline(e.timeline()).unwrap();
        pipeline.set_property("video-sink", &bin);
        let silence = gst::ElementFactory::make("fakesink").build().unwrap();
        pipeline.set_property("audio-sink", &silence);
        let stop = StopLater(pipeline.clone().upcast());
        pipeline.set_state(gst::State::Paused).unwrap();
        let wait = gst::ClockTime::from_seconds(10);
        pipeline.state(wait).0.unwrap();
        // Frame numbers; the fade makes the last one's bars half as bright.
        for (ms, want, light) in [
            (2500, 60, 200..256),
            (3900, 60, 200..256),
            (4510, 60, 90..170),
            (5100, 63, 200..256),
        ] {
            pipeline
                .seek_simple(
                    gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
                    gst::ClockTime::from_mseconds(ms),
                )
                .unwrap();
            pipeline.state(wait).0.unwrap();
            // The picture from before the jump can still come first.
            let to = gst::ClockTime::from_mseconds(ms);
            let sample = loop {
                let sample = sink.try_pull_preroll(wait).expect("a picture");
                if sample.buffer().unwrap().pts() == Some(to) {
                    break sample;
                }
            };
            let s = sample.caps().unwrap().structure(0).unwrap().to_owned();
            let (w, h) = (
                s.get::<i32>("width").unwrap() as usize,
                s.get::<i32>("height").unwrap() as usize,
            );
            let buf = sample.buffer().unwrap().map_readable().unwrap();
            let row = &buf[(h / 2) * w.div_ceil(4) * 4..][..w];
            let top = *row.iter().max().unwrap() as i32;
            assert!(light.contains(&top), "{ms} ms: {top}");
            let n: i32 = (0..10)
                .filter(|b| row[b * w / 10 + w / 20] as i32 > top / 2)
                .map(|b| 1 << b)
                .sum();
            assert!((n - want).abs() <= (ms > 5000) as i32, "{ms} ms shows {n}");
        }
        drop(stop);
    }
}
