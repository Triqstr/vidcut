//! GStreamer side: reads media files and turns the `Model` into a GES timeline
//! that the preview pipeline plays.

use std::collections::HashMap;
use std::path::Path;

use ges::prelude::*;

use crate::effects::{Frame, Painter, Transition};
use crate::model::{Clip, CoverBox, IMAGE_SOURCE_LEN, Lane, Model, Ns, Source, VideoFormat};
use crate::titles::{self, Title};
use crate::volume::{BLOCKS_PER_SECOND, Waveform};

pub struct Engine {
    timeline: ges::Timeline,
    layers: HashMap<Lane, ges::Layer>,
    assets: HashMap<String, ges::UriClipAsset>,
    /// Picture size and rate the timeline is set to.
    format: Option<VideoFormat>,
    /// The GES clip made for each model clip, and what it was made from.
    placed: HashMap<u64, (Placed, ges::Clip)>,
    /// Cover boxes: one layer each, above the video, and what they show.
    box_layers: Vec<ges::Layer>,
    box_clips: Vec<(ges::Layer, ges::Clip)>,
    boxes_shown: Option<(Vec<CoverBox>, Ns, Option<VideoFormat>)>,
    /// Titles: one layer each, above the boxes, and what each one shows.
    title_layers: Vec<ges::Layer>,
    title_clips: HashMap<u64, TitleClip>,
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
}

impl Placed {
    fn of(c: &crate::model::Clip) -> Self {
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
            VideoFormat {
                width: v.width(),
                height: v.height(),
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
            .map(|c| (c.id, Placed::of(c)))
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
        for clip in model.clips() {
            if self.placed.contains_key(&clip.id) {
                continue;
            }
            let ges_clip = self.place(model, clip)?;
            self.placed.insert(clip.id, (Placed::of(clip), ges_clip));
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
            let clip = layer
                .add_asset_full(
                    &asset,
                    Some(gst::ClockTime::from_nseconds(b.start)),
                    Some(gst::ClockTime::ZERO),
                    Some(gst::ClockTime::from_nseconds(end - b.start)),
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
            let sped = !source.image && (clip.speed - 1.0).abs() > 1e-6;
            // A sped-up piece that runs to the end of the file can come out a
            // hair longer than the file, by rounding (the sound's speed has
            // only 7 digits), and GES then refuses it. Starting that much
            // earlier makes it fit.
            let hair = clip.source_len() / 10_000_000 + 10;
            if sped {
                let latest = source.duration.saturating_sub(clip.source_len() + hair);
                if inpoint.saturating_sub(latest) <= 2 * hair {
                    inpoint = inpoint.min(latest);
                }
            }
            // With a speed change the clip is first placed with the length of
            // file it plays, then the speed effect is added and the timeline
            // length set (GES checks the file is long enough at each step).
            let place_len = if sped {
                clip.source_len()
                    .min(source.duration.saturating_sub(inpoint))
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
            if painter.is_some() {
                picture.push(PAINT.to_string());
            }
            if sped && tracks.contains(ges::TrackType::VIDEO) {
                // videorate counts from the start of what it is given, so a
                // section from the middle of a file froze, then jumped
                // ahead. "single-segment" makes everything start at 0.
                picture.push(format!(
                    "identity single-segment=true ! videorate rate={}",
                    clip.speed
                ));
            }
            if !picture.is_empty() {
                let effect = ges::Effect::new(&picture.join(" ! ")).map_err(|e| e.to_string())?;
                ges_clip
                    .add(&effect)
                    .map_err(|e| format!("Cannot add an effect to {}: {e}", source.file_name()))?;
                if let Some(painter) = painter {
                    paint_effects(&effect, painter, if sped { clip.speed } else { 1.0 })?;
                }
            }
            if sped {
                let mut effects = Vec::new();
                if tracks.contains(ges::TrackType::AUDIO) {
                    // "tempo" changes speed but keeps voices at their normal pitch.
                    effects.push(format!("pitch tempo={}", clip.speed));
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
            if (clip.enter.is_some() || clip.leave.is_some())
                && tracks.contains(ges::TrackType::AUDIO)
            {
                for child in ges_clip.children(false) {
                    if child.is::<ges::AudioSource>() {
                        fade_sound(&child, clip, inpoint)?;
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
            .field("width", (f.width.max(2) & !1) as i32)
            .field("height", (f.height.max(2) & !1) as i32)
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

        // Good quality at a sensible speed.
        pipeline.connect_deep_element_added(|_, _, element| {
            let name = element.factory().map(|f| f.name().to_string());
            match name.as_deref() {
                Some("x264enc") => {
                    element.set_property_from_str("pass", "quant");
                    element.set_property("quantizer", 20u32);
                    element.set_property_from_str("speed-preset", "faster");
                }
                Some("avenc_aac" | "fdkaacenc" | "voaacenc")
                    if element.find_property("bitrate").is_some() =>
                {
                    element.set_property_from_str("bitrate", "192000");
                }
                _ => {}
            }
        });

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

/// The element whose frames `paint_effects` paints on.
const PAINT: &str = "videoconvert ! video/x-raw,format={I420,A420} ! identity name=effect-painter";

/// Paints a clip's transitions and look on its frames as they pass. The
/// frames are only touched while there is something to change, so the rest of
/// the clip plays as if it had no effects.
fn paint_effects(effect: &ges::Effect, mut painter: Painter, speed: f64) -> Result<(), String> {
    use gst_video::prelude::*;
    let pad = effect
        .element()
        .and_then(|e| e.downcast::<gst::Bin>().ok())
        .and_then(|b| b.by_name("effect-painter"))
        .and_then(|i| i.static_pad("src"))
        .ok_or("Cannot show an effect: no painter")?;
    let mut format: Option<(gst::Caps, gst_video::VideoInfo)> = None;
    let painter = std::sync::Mutex::new(move |pad: &gst::Pad, buffer: &mut gst::Buffer| {
        // Stream time runs from 0 at the start of the clip (whichever part
        // of the file it plays), at the file's own speed.
        let segment = pad.sticky_event::<gst::event::Segment>(0)?;
        let t = segment
            .segment()
            .downcast_ref::<gst::ClockTime>()?
            .to_stream_time(buffer.pts())?;
        let t = (t.nseconds() as f64 / speed) as Ns;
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

/// Makes a clip's sound rise and fall with its transitions. The times are
/// places in the sound file, so they follow the clip's speed.
fn fade_sound(sound: &ges::TimelineElement, clip: &Clip, inpoint: Ns) -> Result<(), String> {
    use gst_controller::prelude::*;
    let source = sound
        .downcast_ref::<ges::TrackElement>()
        .ok_or("Cannot fade the sound")?;
    source.set_auto_clamp_control_sources(false);
    let curve = gst_controller::InterpolationControlSource::new();
    curve.set_mode(gst_controller::InterpolationMode::Linear);
    let (enter, leave) = clip.transition_lens();
    for t in [0, enter, clip.duration - leave, clip.duration] {
        let at = inpoint + clip.source_offset(t);
        curve.set(
            gst::ClockTime::from_nseconds(at),
            clip.volume * clip.fade_at(t),
        );
    }
    if source.set_control_source(&curve, "volume", "direct-absolute") {
        Ok(())
    } else {
        Err("Cannot fade the sound".into())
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

/// Makes a moving box glide: its place, size and on/off follow the box's
/// points, using GStreamer control sources on the box's picture.
fn animate_box(clip: &ges::Clip, b: &CoverBox, end: Ns, fw: f64, fh: f64) -> Result<(), String> {
    use gst_controller::prelude::*;
    let source = clip
        .children(false)
        .into_iter()
        .find_map(|c| c.downcast::<ges::TrackElement>().ok())
        .ok_or("Cannot move a box")?;
    // Moments to pin down: the box's start and end, and every point inside.
    let mut times: Vec<Ns> = vec![b.start, end];
    times.extend(b.keys.iter().map(|k| k.t.clamp(b.start, end)));
    times.sort();
    times.dedup();
    let rel = |t: Ns| gst::ClockTime::from_nseconds(t - b.start);
    let curve = |name: &str, mode, value: &dyn Fn(Ns) -> f64| -> Result<(), String> {
        let cs = gst_controller::InterpolationControlSource::new();
        cs.set_mode(mode);
        for &t in &times {
            cs.set(rel(t), value(t));
        }
        // An on/off change happens at its moment, not gradually: pin the
        // value just before each point too.
        if mode == gst_controller::InterpolationMode::None {
            for k in &b.keys {
                if k.t > b.start && k.t <= end {
                    cs.set(rel(k.t - 1), value(k.t - 1));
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
    use crate::model::SECOND;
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
            start: SECOND,
            end: None,
            keys: Vec::new(),
        };
        m.add_box(white.clone()).unwrap();
        m.add_box(CoverBox {
            w: 0.25,
            h: 0.5,
            color: 0x000000,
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
}
