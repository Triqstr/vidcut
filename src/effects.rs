//! Transitions (how a clip arrives and leaves: fades, wipes...) and looks
//! (how its picture is coloured: black and white, sepia...).
//!
//! TO ADD ONE, add a line to `TRANSITIONS` or `LOOKS` below. The menu, the
//! preview, the export, saving and the tests all read these two tables, so
//! nothing else has to change. Keep the `key` of an effect once it has been
//! released: it is what saved projects remember.
//!
//! Everything works on the frames of the clip itself, as plain YUV pixels
//! (`Frame`), so a clip without effects costs nothing.

use std::f64::consts::TAU;

use gtk::cairo;
use serde::{Deserialize, Serialize};

use crate::model::{Clip, Ns, SECOND};

/// Draws the part of a w x h picture that is covered. `p` is how much: 0
/// nothing, 1 everything. `leaving` is true at the end of a clip (the cover
/// arrives) and false at the start (it goes away). Any colour will do: only
/// where it draws matters, and see-through paint covers partly.
type Shape = fn(cr: &cairo::Context, w: f64, h: f64, p: f64, leaving: bool);

/// One way for a clip to arrive or leave.
pub struct TransitionKind {
    pub key: &'static str,
    /// Name in the menu.
    pub name: &'static str,
    /// The colour the picture turns into: black (0) or white (1), or between.
    shade: f64,
    /// What is covered; `None` means the whole picture, evenly.
    shape: Option<Shape>,
}

pub const TRANSITIONS: &[TransitionKind] = &[
    transition("fade", "Fade (black)", 0.0, None),
    transition("white", "Fade (white)", 1.0, None),
    transition("wipe", "Wipe", 0.0, Some(wipe)),
    transition("curtains", "Curtains", 0.0, Some(curtains)),
    transition("circle", "Circle", 0.0, Some(circle)),
    transition("blinds", "Blinds", 0.0, Some(blinds)),
    transition("clock", "Clock", 0.0, Some(clock)),
];

/// One way to colour a clip's picture.
pub struct Look {
    pub key: &'static str,
    /// Name in the menu.
    pub name: &'static str,
    /// Added to every pixel: 0 leaves it, 0.1 is a bit brighter.
    brightness: f64,
    /// 1 leaves it, more is stronger.
    contrast: f64,
    /// 1 leaves the colours, 0 is black and white.
    saturation: f64,
    /// Pushes every colour towards (blue, red), from -1 to 1.
    tint: (f64, f64),
    /// Something dark drawn over the picture, such as shaded corners.
    shadow: Option<Shape>,
}

pub const LOOKS: &[Look] = &[
    look("bw", "Black and white", 0.0, 1.05, 0.0, (0.0, 0.0), None),
    look(
        "sepia",
        "Sepia (old photo)",
        0.0,
        1.0,
        0.0,
        (-0.14, 0.09),
        None,
    ),
    look(
        "film",
        "Old film",
        0.02,
        1.2,
        0.0,
        (-0.06, 0.04),
        Some(corners),
    ),
    look("warm", "Warm", 0.01, 1.0, 1.1, (-0.06, 0.05), None),
    look("cool", "Cool", 0.0, 1.0, 1.0, (0.06, -0.05), None),
    look("vivid", "Vivid colours", 0.0, 1.1, 1.4, (0.0, 0.0), None),
    look("faded", "Faded colours", 0.06, 0.8, 0.65, (0.0, 0.0), None),
    look(
        "corners",
        "Dark corners",
        0.0,
        1.0,
        1.0,
        (0.0, 0.0),
        Some(corners),
    ),
];

const fn transition(
    key: &'static str,
    name: &'static str,
    shade: f64,
    shape: Option<Shape>,
) -> TransitionKind {
    TransitionKind {
        key,
        name,
        shade,
        shape,
    }
}

const fn look(
    key: &'static str,
    name: &'static str,
    brightness: f64,
    contrast: f64,
    saturation: f64,
    tint: (f64, f64),
    shadow: Option<Shape>,
) -> Look {
    Look {
        key,
        name,
        brightness,
        contrast,
        saturation,
        tint,
        shadow,
    }
}

// ----- The shapes -----

fn wipe(cr: &cairo::Context, w: f64, h: f64, p: f64, leaving: bool) {
    // Always travels to the right.
    let x = if leaving { 0.0 } else { w * (1.0 - p) };
    cr.rectangle(x, 0.0, w * p, h);
    cr.fill().ok();
}

fn curtains(cr: &cairo::Context, w: f64, h: f64, p: f64, _: bool) {
    cr.rectangle(0.0, 0.0, w / 2.0 * p, h);
    cr.rectangle(w - w / 2.0 * p, 0.0, w / 2.0 * p, h);
    cr.fill().ok();
}

fn circle(cr: &cairo::Context, w: f64, h: f64, p: f64, _: bool) {
    // Everything except a hole in the middle.
    cr.set_fill_rule(cairo::FillRule::EvenOdd);
    cr.rectangle(0.0, 0.0, w, h);
    cr.arc(w / 2.0, h / 2.0, w.hypot(h) / 2.0 * (1.0 - p), 0.0, TAU);
    cr.fill().ok();
}

fn blinds(cr: &cairo::Context, w: f64, h: f64, p: f64, _: bool) {
    const SLATS: usize = 8;
    let slat = h / SLATS as f64;
    for i in 0..SLATS {
        cr.rectangle(0.0, slat * i as f64, w, slat * p);
    }
    cr.fill().ok();
}

fn clock(cr: &cairo::Context, w: f64, h: f64, p: f64, leaving: bool) {
    let (cx, cy, top) = (w / 2.0, h / 2.0, -TAU / 4.0);
    let (from, to) = if leaving {
        (top, top + TAU * p)
    } else {
        (top + TAU * (1.0 - p), top + TAU)
    };
    cr.move_to(cx, cy);
    cr.arc(cx, cy, w.hypot(h), from, to);
    cr.close_path();
    cr.fill().ok();
}

fn corners(cr: &cairo::Context, w: f64, h: f64, _: f64, _: bool) {
    cr.translate(w / 2.0, h / 2.0);
    cr.scale(w / 2.0, h / 2.0);
    let g = cairo::RadialGradient::new(0.0, 0.0, 0.55, 0.0, 0.0, 1.45);
    g.add_color_stop_rgba(0.0, 0.0, 0.0, 0.0, 0.0);
    g.add_color_stop_rgba(1.0, 0.0, 0.0, 0.0, 0.9);
    if cr.set_source(&g).is_ok() {
        cr.paint().ok();
    }
}

// ----- What a clip remembers -----

/// How long a new transition takes.
pub const DEFAULT_LEN: Ns = SECOND;
pub const MIN_LEN: Ns = SECOND / 10;
pub const MAX_LEN: Ns = 30 * SECOND;
/// The plain fade, which is also the only one sound has.
pub const FADE: &str = "fade";

/// A clip's own transition: which one, and how long it takes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transition {
    pub kind: String,
    pub len: Ns,
}

impl Transition {
    /// An effect this version doesn't know (from a newer version) is a fade.
    pub fn about(&self) -> &'static TransitionKind {
        TRANSITIONS
            .iter()
            .find(|t| t.key == self.kind)
            .unwrap_or(&TRANSITIONS[0])
    }
}

/// `None` for an unknown look (from a newer version).
pub fn find_look(key: &str) -> Option<&'static Look> {
    LOOKS.iter().find(|l| l.key == key)
}

// ----- Painting -----

/// A picture as 8-bit YUV 4:2:0 (I420, or A420 with see-through parts).
/// `strides` are the bytes from one row to the next.
pub struct Frame<'a> {
    pub planes: [&'a mut [u8]; 4],
    pub strides: [usize; 4],
    pub width: usize,
    pub height: usize,
    /// Brightness runs 0-255 instead of the usual 16-235.
    pub full_range: bool,
}

impl Frame<'_> {
    fn levels(&self) -> (f64, f64) {
        if self.full_range {
            (0.0, 255.0)
        } else {
            (16.0, 235.0)
        }
    }

    fn map(&mut self, plane: usize, f: impl Fn(f64) -> f64) {
        let table: Vec<u8> = (0..256)
            .map(|v| f(v as f64).round().clamp(0.0, 255.0) as u8)
            .collect();
        for v in self.planes[plane].iter_mut() {
            *v = table[*v as usize];
        }
    }

    /// Mixes the whole picture with a grey (0 black, 1 white).
    fn cover_evenly(&mut self, shade: f64, p: f64) {
        let (lo, hi) = self.levels();
        let grey = lo + (hi - lo) * shade;
        self.map(0, |v| v + (grey - v) * p);
        for plane in [1, 2] {
            self.map(plane, |v| v + (128.0 - v) * p);
        }
        self.map(3, |v| v + (255.0 - v) * p);
    }

    /// Mixes the picture with a grey where `mask` is drawn.
    fn cover(&mut self, shade: f64, mask: &Mask) {
        let (lo, hi) = self.levels();
        let grey = (lo + (hi - lo) * shade).round() as u8;
        for (plane, colour) in [(0, grey), (1, 128), (2, 128), (3, 255)] {
            // The two colour planes have half the width and height.
            let step = if plane == 1 || plane == 2 { 2 } else { 1 };
            let (w, h) = (self.width.div_ceil(step), self.height.div_ceil(step));
            let stride = self.strides[plane].max(1);
            for (y, row) in self.planes[plane].chunks_mut(stride).take(h).enumerate() {
                let cover = &mask.data[y * step * mask.stride..];
                for (x, v) in row.iter_mut().take(w).enumerate() {
                    let m = cover[x * step] as u32;
                    if m != 0 {
                        *v = ((*v as u32 * (255 - m) + colour as u32 * m + 127) / 255) as u8;
                    }
                }
            }
        }
    }
}

/// How much of each pixel is covered, 0 to 255.
struct Mask {
    data: Vec<u8>,
    stride: usize,
}

impl Mask {
    fn draw(shape: Shape, w: usize, h: usize, p: f64, leaving: bool) -> Option<Mask> {
        let mut s = cairo::ImageSurface::create(cairo::Format::A8, w as i32, h as i32).ok()?;
        {
            let cr = cairo::Context::new(&s).ok()?;
            shape(&cr, w as f64, h as f64, p, leaving);
        }
        let stride = s.stride() as usize;
        let data = s.data().ok()?.to_vec();
        Some(Mask { data, stride })
    }
}

/// Everything to be done to one clip's picture.
pub struct Painter {
    enter: Option<(&'static TransitionKind, Ns)>,
    leave: Option<(&'static TransitionKind, Ns)>,
    duration: Ns,
    look: Option<&'static Look>,
    /// The look's shadow, drawn once: (width, height, mask).
    shadow: Option<(usize, usize, Option<Mask>)>,
}

impl Painter {
    /// `None` when the clip's picture is shown as it is.
    pub fn of(clip: &Clip) -> Option<Painter> {
        let (enter_len, leave_len) = clip.transition_lens();
        let p = Painter {
            enter: clip.enter.as_ref().map(|t| (t.about(), enter_len)),
            leave: clip.leave.as_ref().map(|t| (t.about(), leave_len)),
            duration: clip.duration,
            look: clip.look.as_deref().and_then(find_look),
            shadow: None,
        };
        (p.enter.is_some() || p.leave.is_some() || p.look.is_some()).then_some(p)
    }

    /// The transition going on `t` into the clip: which, how much is
    /// covered, and whether the clip is leaving.
    fn covered(&self, t: Ns) -> Option<(&'static TransitionKind, f64, bool)> {
        if let Some((kind, len)) = self.enter
            && t < len
        {
            return Some((kind, 1.0 - t as f64 / len as f64, false));
        }
        let (kind, len) = self.leave?;
        let into = (t + len).checked_sub(self.duration)?;
        // Done one frame early, so that the last picture is fully covered.
        let ramp = len.saturating_sub(SECOND / 24).max(1);
        Some((kind, (into as f64 / ramp as f64).min(1.0), true))
    }

    /// Whether anything has to be drawn `t` into the clip.
    pub fn changes(&self, t: Ns) -> bool {
        self.look.is_some() || self.covered(t).is_some_and(|c| c.1 > 0.0)
    }

    pub fn paint(&mut self, frame: &mut Frame, t: Ns) {
        let (w, h) = (frame.width, frame.height);
        if let Some(look) = self.look {
            let (lo, hi) = frame.levels();
            let mid = (lo + hi) / 2.0;
            let add = look.brightness * (hi - lo);
            frame.map(0, |v| (mid + (v - mid) * look.contrast + add).clamp(lo, hi));
            for (plane, tint) in [(1, look.tint.0), (2, look.tint.1)] {
                frame.map(plane, |v| {
                    128.0 + (v - 128.0) * look.saturation + tint * 128.0
                });
            }
            if let Some(shape) = look.shadow {
                if !matches!(self.shadow, Some((sw, sh, _)) if (sw, sh) == (w, h)) {
                    self.shadow = Some((w, h, Mask::draw(shape, w, h, 1.0, false)));
                }
                if let Some((_, _, Some(mask))) = &self.shadow {
                    frame.cover(0.0, mask);
                }
            }
        }
        if let Some((kind, p, leaving)) = self.covered(t) {
            match kind.shape {
                None => frame.cover_evenly(kind.shade, p),
                Some(shape) => {
                    if let Some(mask) = Mask::draw(shape, w, h, p, leaving) {
                        frame.cover(kind.shade, &mask);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 64;
    const H: usize = 32;

    fn clip(json: &str) -> Clip {
        serde_json::from_str(&format!(
            r#"{{"id":1,"source":0,"lane":"Video","linked":true,"start":0,"inpoint":0,"duration":4000000000{json}}}"#
        ))
        .unwrap()
    }

    /// Paints a bright, colourful frame; returns the average brightness and
    /// how far the colours are from grey.
    fn paint(c: &Clip, t: Ns) -> (f64, f64) {
        let (mut y, mut u, mut v) = (vec![180; W * H], vec![90; W * H / 4], vec![160; W * H / 4]);
        let mut frame = Frame {
            planes: [&mut y, &mut u, &mut v, &mut []],
            strides: [W, W / 2, W / 2, 0],
            width: W,
            height: H,
            full_range: false,
        };
        let mut p = Painter::of(c).unwrap();
        if p.changes(t) {
            p.paint(&mut frame, t);
        }
        let avg = |d: &[u8]| d.iter().map(|&v| v as f64).sum::<f64>() / d.len() as f64;
        (avg(&y), (avg(&u) - 128.0).abs() + (avg(&v) - 128.0).abs())
    }

    #[test]
    fn every_transition_covers_and_uncovers() {
        for t in TRANSITIONS {
            let c = clip(&format!(
                r#","enter":{{"kind":"{0}","len":1000000000}},"leave":{{"kind":"{0}","len":1000000000}}"#,
                t.key
            ));
            let hidden = if t.shade > 0.5 { 235.0 } else { 16.0 };
            let (first, last) = (paint(&c, 0), paint(&c, 4 * SECOND - SECOND / 30));
            for (y, colour) in [first, last] {
                assert!((y - hidden).abs() < 1.0 && colour < 1.0, "{}: {y}", t.key);
            }
            for half in [SECOND / 2, 3 * SECOND + SECOND / 2] {
                let y = paint(&c, half).0;
                assert!((y - hidden).abs() > 10.0, "{}: {y}", t.key);
                assert!((y - 180.0).abs() > 10.0, "{}: {y}", t.key);
            }
            assert_eq!(paint(&c, 2 * SECOND), (180.0, 70.0), "{}", t.key);
        }
    }

    #[test]
    fn every_look_changes_the_picture() {
        for l in LOOKS {
            let c = clip(&format!(r#","look":"{}""#, l.key));
            assert_ne!(paint(&c, 2 * SECOND), (180.0, 70.0), "{}", l.key);
        }
        assert_eq!(paint(&clip(r#","look":"bw""#), 0).1, 0.0);
    }

    #[test]
    fn keys_are_unique() {
        let mut keys: Vec<_> = TRANSITIONS.iter().map(|t| t.key).collect();
        keys.extend(LOOKS.iter().map(|l| l.key));
        let all = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), all);
        assert_eq!(TRANSITIONS[0].key, FADE);
    }

    #[test]
    fn effects_of_a_newer_version_still_open() {
        let c = clip(r#","enter":{"kind":"warp","len":1000000000},"look":"hologram""#);
        assert_eq!(paint(&c, 0).0, 16.0, "an unknown transition is a fade");
        assert_eq!(paint(&c, 2 * SECOND).0, 180.0, "an unknown look is ignored");
    }
}
