//! The editing project: a GES timeline with one video layer and one audio layer.
//!
//! Video files (MP4) go on the video layer, one after another.
//! Audio-only files (MP3) go on the audio layer, one after another.

use std::path::{Path, PathBuf};

use ges::prelude::*;

/// Which layer a clip was placed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Video,
    Audio,
}

/// What the window needs to know about a newly imported file.
#[derive(Debug, Clone)]
pub struct ImportedClip {
    pub path: PathBuf,
    pub kind: MediaKind,
    pub start: gst::ClockTime,
    pub duration: gst::ClockTime,
}

pub struct Project {
    timeline: ges::Timeline,
    video_layer: ges::Layer,
    audio_layer: ges::Layer,
}

impl Project {
    /// Creates an empty project. `gst::init()` and `ges::init()` must have run.
    pub fn new() -> Self {
        let timeline = ges::Timeline::new_audio_video();
        let video_layer = timeline.append_layer();
        let audio_layer = timeline.append_layer();
        Project {
            timeline,
            video_layer,
            audio_layer,
        }
    }

    pub fn timeline(&self) -> &ges::Timeline {
        &self.timeline
    }

    /// Total length of the timeline.
    pub fn duration(&self) -> gst::ClockTime {
        self.timeline.duration()
    }

    pub fn is_empty(&self) -> bool {
        self.video_layer.clips().is_empty() && self.audio_layer.clips().is_empty()
    }

    /// Reads a media file and adds it at the end of the matching layer.
    pub fn import(&self, path: &Path) -> Result<ImportedClip, String> {
        let path = path
            .canonicalize()
            .map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
        let uri = gst::glib::filename_to_uri(&path, None)
            .map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
        let asset = ges::UriClipAsset::request_sync(&uri)
            .map_err(|e| format!("Cannot read {}: {e}", path.display()))?;

        let formats = asset.supported_formats();
        let kind = if formats.contains(ges::TrackType::VIDEO) {
            MediaKind::Video
        } else if formats.contains(ges::TrackType::AUDIO) {
            MediaKind::Audio
        } else {
            return Err(format!("{} has no video or audio", path.display()));
        };
        if asset.is_image() {
            return Err(format!("{} is a still image, not a video", path.display()));
        }

        let duration = asset
            .duration()
            .filter(|d| !d.is_zero())
            .ok_or_else(|| format!("{} has no length", path.display()))?;

        let layer = match kind {
            MediaKind::Video => &self.video_layer,
            MediaKind::Audio => &self.audio_layer,
        };
        let start = layer_end(layer);
        layer
            .add_asset_full(
                &asset,
                Some(start),
                Some(gst::ClockTime::ZERO),
                Some(duration),
                ges::TrackType::UNKNOWN,
            )
            .map_err(|e| format!("Cannot add {}: {e}", path.display()))?;
        self.timeline.commit();

        Ok(ImportedClip {
            path,
            kind,
            start,
            duration,
        })
    }
}

impl Default for Project {
    fn default() -> Self {
        Self::new()
    }
}

/// The time where the last clip on a layer ends.
fn layer_end(layer: &ges::Layer) -> gst::ClockTime {
    layer
        .clips()
        .iter()
        .map(|c| c.start() + c.duration())
        .max()
        .unwrap_or(gst::ClockTime::ZERO)
}

/// Formats a time as M:SS.t, or H:MM:SS.t past an hour.
pub fn format_time(t: gst::ClockTime) -> String {
    let tenths = t.mseconds() / 100;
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

    fn init() {
        gst::init().unwrap();
        ges::init().unwrap();
    }

    fn media(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/media")
            .join(name)
    }

    fn near(a: gst::ClockTime, b: gst::ClockTime) -> bool {
        a.nseconds().abs_diff(b.nseconds()) < 100_000_000
    }

    #[test]
    fn formats_times() {
        assert_eq!(format_time(gst::ClockTime::ZERO), "0:00.0");
        assert_eq!(format_time(gst::ClockTime::from_mseconds(65_430)), "1:05.4");
        assert_eq!(
            format_time(gst::ClockTime::from_seconds(3600 + 2 * 60 + 3)),
            "1:02:03.0"
        );
    }

    #[test]
    fn new_project_is_empty() {
        init();
        let p = Project::new();
        assert!(p.is_empty());
        assert_eq!(p.duration(), gst::ClockTime::ZERO);
    }

    #[test]
    fn mp4_goes_on_video_layer_and_appends() {
        init();
        let p = Project::new();
        let a = p.import(&media("sample.mp4")).unwrap();
        assert_eq!(a.kind, MediaKind::Video);
        assert_eq!(a.start, gst::ClockTime::ZERO);
        assert!(near(a.duration, gst::ClockTime::from_seconds(2)));

        let b = p.import(&media("sample.mp4")).unwrap();
        assert_eq!(b.start, a.duration);
        assert!(near(p.duration(), gst::ClockTime::from_seconds(4)));
        assert!(!p.is_empty());
    }

    #[test]
    fn mp3_goes_on_audio_layer_from_zero() {
        init();
        let p = Project::new();
        p.import(&media("sample.mp4")).unwrap();
        let a = p.import(&media("sample.mp3")).unwrap();
        assert_eq!(a.kind, MediaKind::Audio);
        assert_eq!(a.start, gst::ClockTime::ZERO);
        assert!(near(a.duration, gst::ClockTime::from_seconds(3)));
        assert!(near(p.duration(), gst::ClockTime::from_seconds(3)));
    }

    #[test]
    fn rejects_non_media_and_missing_files() {
        init();
        let p = Project::new();
        assert!(p.import(Path::new(file!())).is_err());
        assert!(p.import(&media("does-not-exist.mp4")).is_err());
        assert!(p.is_empty());
    }
}
