//! Animated titles: what a title is, and drawing it at any moment.
//!
//! The same drawing code is used for the video (engine.rs), the picture in
//! the title window and the title being dragged on the preview, so they
//! always look the same.

use gtk::{cairo, pango};
use serde::{Deserialize, Serialize};

use crate::model::{Ns, SECOND};

/// Text drawn over the video. The background is see-through.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Title {
    pub id: u64,
    pub text: String,
    pub effect: Effect,
    /// Font name in Pango's form, for example "Sans Bold".
    pub font: String,
    /// Letter size, as a fraction of the picture's height.
    pub size: f64,
    /// 0xRRGGBB.
    pub color: u32,
    /// Dark edge around the letters, so they show on any picture.
    pub edge: bool,
    /// The middle of the text, as fractions of the picture.
    pub x: f64,
    pub y: f64,
    /// When it shows on the timeline.
    pub start: Ns,
    pub duration: Ns,
}

pub const DEFAULT_LEN: Ns = 4 * SECOND;
pub const MIN_TITLE: Ns = SECOND / 2;
pub const MIN_SIZE: f64 = 0.03;
pub const MAX_SIZE: f64 = 0.5;

impl Default for Title {
    fn default() -> Self {
        Title {
            id: 0,
            text: String::new(),
            effect: Effect::DropLetters,
            font: "Sans Bold".into(),
            size: 0.12,
            color: 0xffffff,
            edge: true,
            x: 0.5,
            y: 0.5,
            start: 0,
            duration: DEFAULT_LEN,
        }
    }
}

impl Title {
    pub fn end(&self) -> Ns {
        self.start + self.duration
    }

    pub fn shows_at(&self, t: Ns) -> bool {
        self.start <= t && t < self.end()
    }

    /// Sizes, place and length kept within sensible limits.
    pub fn clamped(mut self) -> Self {
        let ok = |v: f64, or: f64| if v.is_finite() { v } else { or };
        self.size = ok(self.size, 0.12).clamp(MIN_SIZE, MAX_SIZE);
        self.x = ok(self.x, 0.5).clamp(0.0, 1.0);
        self.y = ok(self.y, 0.5).clamp(0.0, 1.0);
        if self.effect == Effect::Credits {
            // They travel the whole height, wherever they are put.
            self.y = 0.5;
        }
        self.duration = self.duration.max(MIN_TITLE);
        self
    }

    /// First line, for the timeline.
    pub fn label(&self) -> String {
        self.text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// How many letters and words it has.
    fn counts(&self) -> (usize, usize) {
        let letters = self.text.chars().filter(|c| !c.is_whitespace()).count();
        (letters, self.text.split_whitespace().count())
    }

    /// When the title has fully arrived: a good moment to look at it.
    pub fn settled_at(&self) -> Ns {
        let d = secs(self.duration);
        let (n, words) = self.counts();
        let t = if self.effect == Effect::Credits {
            d / 2.0
        } else {
            in_time(self.effect, n, words, d) + 0.05
        };
        self.start + (t * SECOND as f64) as Ns
    }
}

fn secs(t: Ns) -> f64 {
    t as f64 / SECOND as f64
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Effect {
    Plain,
    Fade,
    Typewriter,
    DropLetters,
    SpinLetters,
    DoorLetters,
    Words,
    Pop,
    Slide,
    Rise,
    Wave,
    Neon,
    Shine,
    Rainbow,
    Credits,
}

impl Effect {
    pub const ALL: [Effect; 15] = [
        Effect::DropLetters,
        Effect::SpinLetters,
        Effect::DoorLetters,
        Effect::Typewriter,
        Effect::Pop,
        Effect::Words,
        Effect::Slide,
        Effect::Rise,
        Effect::Fade,
        Effect::Wave,
        Effect::Neon,
        Effect::Shine,
        Effect::Rainbow,
        Effect::Credits,
        Effect::Plain,
    ];

    /// Name and what it does.
    pub fn about(self) -> (&'static str, &'static str) {
        match self {
            Effect::Plain => ("Plain", "Just shows, with no movement."),
            Effect::Fade => ("Fade", "Fades in gently, then fades out."),
            Effect::Typewriter => ("Typewriter", "Types itself out, one letter at a time."),
            Effect::DropLetters => ("Dropping letters", "Letters fall in one by one and bounce."),
            Effect::SpinLetters => (
                "Rotating letters",
                "Letters spin in, wait to be read, spin away.",
            ),
            Effect::DoorLetters => (
                "Revolving letters",
                "Letters turn around like a revolving door.",
            ),
            Effect::Words => ("Word by word", "Each word pops in after the one before."),
            Effect::Pop => ("Pop", "Springs up from nothing to full size."),
            Effect::Slide => (
                "Slide across",
                "Slides in from the left, leaves to the right.",
            ),
            Effect::Rise => ("Rise", "Floats up into place."),
            Effect::Wave => ("Wave", "Letters bob up and down like a wave."),
            Effect::Neon => ("Neon glow", "Flickers on like a neon sign, then glows."),
            Effect::Shine => ("Shine", "A bright glint sweeps across the letters."),
            Effect::Rainbow => ("Rainbow", "Colours flow through the letters."),
            Effect::Credits => ("Rolling credits", "Rolls up the screen from bottom to top."),
        }
    }
}

/// Seconds the title takes to arrive: never more than 60% of its time, so
/// there is always a moment to read it.
fn in_time(effect: Effect, letters: usize, words: usize, dur: f64) -> f64 {
    let n = letters.max(1) as f64;
    if matches!(effect, Effect::SpinLetters | Effect::DoorLetters) {
        return spin_time(n, words, dur);
    }
    let natural = match effect {
        Effect::Plain | Effect::Credits | Effect::SpinLetters | Effect::DoorLetters => 0.0,
        Effect::Fade => 0.8,
        Effect::Typewriter => 0.08 * n,
        Effect::DropLetters => 0.06 * (n - 1.0) + 0.7,
        Effect::Words => 0.3 * (words.max(1) as f64 - 1.0) + 0.4,
        Effect::Pop => 0.6,
        Effect::Slide => 0.8,
        Effect::Rise => 0.9,
        Effect::Neon => 0.9,
        Effect::Wave | Effect::Shine | Effect::Rainbow => 0.5,
    };
    natural.min(dur * 0.6)
}

/// Seconds rotating and revolving letters take to arrive, and again to leave. The pause to
/// read them comes first: with many words in a short time they spin faster.
fn spin_time(letters: f64, words: usize, dur: f64) -> f64 {
    let read = 0.6 + 0.3 * words as f64;
    let room = ((dur - read) / 2.0).clamp(dur * 0.15, dur * 0.3);
    (0.07 * (letters - 1.0) + SPIN).min(room)
}

/// Seconds one letter takes to spin into place.
const SPIN: f64 = 0.9;

/// Seconds the title takes to leave.
fn out_time(effect: Effect, letters: usize, words: usize, dur: f64) -> f64 {
    match effect {
        Effect::SpinLetters | Effect::DoorLetters => in_time(effect, letters, words, dur),
        Effect::Plain | Effect::Credits => 0.0,
        Effect::Slide => 0.6f64.min(dur * 0.25),
        _ => 0.5f64.min(dur * 0.25),
    }
}

fn ease_out(u: f64) -> f64 {
    1.0 - (1.0 - u.clamp(0.0, 1.0)).powi(3)
}

/// Goes a little past 1 and comes back.
fn spring(u: f64) -> f64 {
    let u = u.clamp(0.0, 1.0) - 1.0;
    1.0 + 2.7 * u * u * u + 1.7 * u * u
}

/// Falls to 1 and bounces twice.
fn bounce(u: f64) -> f64 {
    let u = u.clamp(0.0, 1.0);
    let hop = |c: f64, floor: f64| 7.5625 * (u - c) * (u - c) + floor;
    if u < 1.0 / 2.75 {
        hop(0.0, 0.0)
    } else if u < 2.0 / 2.75 {
        hop(1.5 / 2.75, 0.75)
    } else if u < 2.5 / 2.75 {
        hop(2.25 / 2.75, 0.9375)
    } else {
        hop(2.625 / 2.75, 0.984375)
    }
}

/// How one letter (or the whole title) is placed at a moment.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    /// Sideways, in picture widths; up and down, in line heights.
    dx: f64,
    dy: f64,
    scale: f64,
    alpha: f64,
    /// Turned clockwise, in full circles.
    turn: f64,
    /// Turned like a revolving door, in full circles: seen from the side at a
    /// quarter, from behind at a half.
    door: f64,
}

impl Pose {
    /// How wide a letter turned like a door looks: 1 from the front, -1
    /// (mirrored) from behind. Never quite 0, which can't be drawn.
    fn width(&self) -> f64 {
        let c = (self.door * std::f64::consts::TAU).cos();
        if self.door == 0.0 {
            1.0
        } else {
            c.abs().max(0.02).copysign(c)
        }
    }
}

const REST: Pose = Pose {
    dx: 0.0,
    dy: 0.0,
    scale: 1.0,
    alpha: 1.0,
    turn: 0.0,
    door: 0.0,
};

/// Where a letter is among the others.
#[derive(Clone, Copy)]
struct Place {
    letter: usize,
    letters: usize,
    word: usize,
    words: usize,
}

/// One letter's own movement, `t` seconds into a title lasting `dur`.
fn letter_pose(effect: Effect, t: f64, dur: f64, p: Place) -> Pose {
    let arrive = in_time(effect, p.letters, p.words, dur);
    // How far the i-th of n is, `t` seconds into a movement: they start one
    // after the other so that the last one is done exactly at `arrive`.
    let turn_at = |t: f64, i: usize, n: usize, each: f64| {
        let each = each.min(arrive).max(1e-3);
        let step = if n > 1 {
            (arrive - each) / (n - 1) as f64
        } else {
            0.0
        };
        (t - i as f64 * step) / each
    };
    let turn = |i, n, each| turn_at(t, i, n, each);
    match effect {
        Effect::Typewriter => {
            let shown = t >= (p.letter as f64) * arrive / p.letters.max(1) as f64;
            Pose {
                alpha: shown as u8 as f64,
                ..REST
            }
        }
        Effect::DropLetters => {
            let u = turn(p.letter, p.letters, 0.7);
            Pose {
                dy: -(1.0 - bounce(u)),
                alpha: (u * 5.0).clamp(0.0, 1.0),
                ..REST
            }
        }
        Effect::SpinLetters => {
            // Once round into place, and once round again on the way out.
            let leave = out_time(effect, p.letters, p.words, dur);
            // Short enough that they always visibly follow one another.
            let each = if p.letters > 1 {
                SPIN.min(arrive * 0.6)
            } else {
                SPIN
            };
            let u = ease_out(turn(p.letter, p.letters, each));
            let o = turn_at(t - (dur - leave), p.letter, p.letters, each).clamp(0.0, 1.0);
            let o = o.powi(3);
            let here = u * (1.0 - o);
            Pose {
                scale: 0.2 + 0.8 * here,
                alpha: (here * 2.0).min(1.0),
                turn: u - 1.0 + o,
                ..REST
            }
        }
        Effect::DoorLetters => {
            // From the side, round past its back to the front; then on round
            // the same way until it is seen from the side again.
            let leave = out_time(effect, p.letters, p.words, dur);
            let each = if p.letters > 1 {
                SPIN.min(arrive * 0.6)
            } else {
                SPIN
            };
            let u = turn(p.letter, p.letters, each).clamp(0.0, 1.0);
            let o = turn_at(t - (dur - leave), p.letter, p.letters, each).clamp(0.0, 1.0);
            Pose {
                alpha: (u > 0.0 && o < 1.0) as u8 as f64,
                door: 0.75 * (o * o - (1.0 - u).powi(2)),
                ..REST
            }
        }
        Effect::Words => {
            let u = turn(p.word, p.words, 0.4);
            Pose {
                dy: 0.25 * (1.0 - ease_out(u)),
                scale: 0.6 + 0.4 * spring(u),
                alpha: (u * 3.0).clamp(0.0, 1.0),
                ..REST
            }
        }
        Effect::Wave => Pose {
            dy: 0.16 * (t * 4.0 - p.letter as f64 * 0.55).sin(),
            ..REST
        },
        _ => REST,
    }
}

/// The movement of the title as a whole.
fn whole_pose(effect: Effect, t: f64, dur: f64, letters: usize, words: usize) -> Pose {
    let arrive = in_time(effect, letters, words, dur);
    let u = if arrive > 0.0 { t / arrive } else { 1.0 };
    let leave = out_time(effect, letters, words, dur);
    // 0 while showing, up to 1 at the very end.
    let o = if leave > 0.0 {
        ((t - (dur - leave)) / leave).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mut pose = Pose {
        alpha: 1.0 - o,
        ..REST
    };
    match effect {
        Effect::Fade | Effect::Wave | Effect::Shine | Effect::Rainbow => {
            pose.alpha = pose.alpha.min(u.clamp(0.0, 1.0));
        }
        // Each letter leaves by itself.
        Effect::SpinLetters | Effect::DoorLetters => pose.alpha = 1.0,
        Effect::Pop => {
            pose.scale = spring(u).max(0.0) * (1.0 - o * o);
            pose.alpha = pose.alpha.min((u * 4.0).clamp(0.0, 1.0));
        }
        Effect::Slide => {
            pose.dx = -(1.0 - ease_out(u)) + o * o * o;
            pose.alpha = 1.0;
        }
        Effect::Rise => {
            pose.dy = 0.9 * (1.0 - ease_out(u));
            pose.alpha = pose.alpha.min(ease_out(u));
        }
        Effect::Neon => {
            // On, off, on, off, on for good.
            let lit = match u {
                u if u < 0.15 => 0.7,
                u if u < 0.3 => 0.1,
                u if u < 0.45 => 0.85,
                u if u < 0.65 => 0.2,
                _ => 1.0,
            };
            pose.alpha = pose.alpha.min(lit);
        }
        _ => {}
    }
    pose
}

/// True while the picture of the title does not change, so the last one can
/// be used again.
pub fn is_still(title: &Title, t: Ns) -> bool {
    let (t, d) = (secs(t), secs(title.duration));
    let settled = secs(title.settled_at() - title.start);
    let (letters, words) = title.counts();
    let leaving = d - out_time(title.effect, letters, words, d);
    match title.effect {
        Effect::Wave | Effect::Neon | Effect::Shine | Effect::Rainbow | Effect::Credits => false,
        // The typing mark blinks a little longer.
        Effect::Typewriter => t > settled + CURSOR_STAYS && t < leaving,
        _ => t > settled && t < leaving,
    }
}

const CURSOR_STAYS: f64 = 1.3;

/// Left, top, width and height, in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

fn layout(cr: &cairo::Context, title: &Title, w: f64, h: f64) -> pango::Layout {
    let layout = pangocairo::functions::create_layout(cr);
    exact(&layout);
    let mut font = pango::FontDescription::from_string(&title.font);
    font.set_absolute_size((title.size * h).max(1.0) * pango::SCALE as f64);
    layout.set_font_description(Some(&font));
    layout.set_width((w * 0.94) as i32 * pango::SCALE);
    layout.set_wrap(pango::WrapMode::WordChar);
    layout.set_alignment(pango::Alignment::Center);
    layout.set_text(&title.text);
    layout
}

/// Letters are placed by their exact size, so a small preview and the
/// full-size video break lines in the same places.
fn exact(layout: &pango::Layout) {
    if let Ok(mut options) = cairo::FontOptions::new() {
        options.set_hint_style(cairo::HintStyle::None);
        options.set_hint_metrics(cairo::HintMetrics::Off);
        options.set_antialias(cairo::Antialias::Gray);
        pangocairo::functions::context_set_font_options(&layout.context(), Some(&options));
    }
    layout.context().set_round_glyph_positions(false);
    layout.context_changed();
}

/// A context for measuring only.
fn scratch() -> cairo::Context {
    let s = cairo::ImageSurface::create(cairo::Format::ARgb32, 1, 1).expect("tiny surface");
    cairo::Context::new(&s).expect("tiny context")
}

/// Where the text itself is on a picture of `w` by `h`.
pub fn text_area(title: &Title, w: f64, h: f64) -> Area {
    area_of(&layout(&scratch(), title, w, h), title, w, h)
}

fn area_of(layout: &pango::Layout, title: &Title, w: f64, h: f64) -> Area {
    let (_, r) = layout.extents();
    let px = |v: i32| v as f64 / pango::SCALE as f64;
    Area {
        x: title.x * w - px(r.width()) / 2.0,
        y: title.y * h - px(r.height()) / 2.0,
        w: px(r.width()),
        h: px(r.height()),
    }
}

/// The rows of the picture (top, height) the title can touch during its
/// effect. Only these are drawn and mixed into the video, which is much
/// less work than the whole picture.
pub fn band(title: &Title, w: u32, h: u32) -> (i32, i32) {
    let full = (0, h as i32);
    if title.effect == Effect::Credits {
        return full;
    }
    let a = text_area(title, w as f64, h as f64);
    let line = title.size * h as f64;
    let (above, below) = match title.effect {
        Effect::DropLetters => (1.7, 0.4),
        Effect::Rise => (0.4, 1.5),
        // Wide letters reach further up and down while on their side.
        Effect::SpinLetters => (0.8, 0.8),
        Effect::Pop => (0.4 + 0.1 * a.h / line, 0.4 + 0.1 * a.h / line),
        _ => (0.5, 0.5),
    };
    // Even numbers: the video's colours are stored for pairs of rows.
    let top = ((a.y - above * line).floor().max(0.0) as i32) & !1;
    let bottom = ((a.y + a.h + below * line).ceil().min(h as f64) as i32 + 1) & !1;
    let bottom = bottom.min(h as i32);
    if bottom - top < 2 {
        full
    } else {
        (top, bottom - top)
    }
}

/// A piece of text that moves on its own.
struct Letter {
    text: String,
    /// Left edge, baseline and width, within the layout.
    x: f64,
    base: f64,
    w: f64,
    place: Place,
}

fn letters(layout: &pango::Layout, text: &str) -> Vec<Letter> {
    let px = |v: i32| v as f64 / pango::SCALE as f64;
    let mut found = Vec::new();
    let mut iter = layout.iter();
    loop {
        let (_, r) = iter.cluster_extents();
        found.push((
            iter.index() as usize,
            px(r.x()),
            px(iter.baseline()),
            px(r.width()),
        ));
        if !iter.next_cluster() {
            break;
        }
    }
    // In reading order, each reaching to where the next begins.
    found.sort_by_key(|f| f.0);
    found.dedup_by_key(|f| f.0);
    let mut out: Vec<Letter> = Vec::new();
    let mut word = 0;
    let mut gap = false;
    for (i, &(from, x, base, w)) in found.iter().enumerate() {
        let to = found.get(i + 1).map_or(text.len(), |n| n.0);
        let piece = text.get(from..to).unwrap_or("").trim_end();
        // The spaces between words are not drawn.
        if piece.trim().is_empty() {
            gap = true;
            continue;
        }
        if gap && !out.is_empty() {
            word += 1;
        }
        gap = text[from..to].ends_with(char::is_whitespace);
        out.push(Letter {
            text: piece.to_string(),
            x,
            base,
            w,
            place: Place {
                letter: out.len(),
                letters: 0,
                word,
                words: 0,
            },
        });
    }
    let n = out.len();
    for l in &mut out {
        l.place.letters = n;
        l.place.words = word + 1;
    }
    out
}

fn rgb(c: u32) -> (f64, f64, f64) {
    let part = |s: u32| ((c >> s) & 0xff) as f64 / 255.0;
    (part(16), part(8), part(0))
}

fn mix(a: (f64, f64, f64), b: (f64, f64, f64), f: f64) -> (f64, f64, f64) {
    (
        a.0 + (b.0 - a.0) * f,
        a.1 + (b.1 - a.1) * f,
        a.2 + (b.2 - a.2) * f,
    )
}

/// A strong colour; `hue` goes round once from 0 to 1.
fn hue(hue: f64) -> (f64, f64, f64) {
    let part = |shift: f64| {
        let h = (hue + shift).rem_euclid(1.0) * 6.0;
        0.15 + 0.85 * ((h - 3.0).abs() - 1.0).clamp(0.0, 1.0)
    };
    (part(0.0), part(2.0 / 3.0), part(1.0 / 3.0))
}

/// The glow behind neon letters: wide faint strokes under narrower ones.
/// Wide strokes are slow to draw, and a glow is blurry anyway, so it is drawn
/// small and enlarged.
fn draw_glow(
    cr: &cairo::Context,
    layout: &pango::Layout,
    area: Area,
    shift: f64,
    line: f64,
    color: (f64, f64, f64),
    strength: f64,
) -> Result<(), cairo::Error> {
    let k = (16.0 / line).clamp(0.05, 1.0);
    let margin = line * 0.45;
    let size = |v: f64| ((v + 2.0 * margin) * k).ceil() as i32 + 1;
    let small = cairo::ImageSurface::create(cairo::Format::ARgb32, size(area.w), size(area.h))?;
    let g = cairo::Context::new(&small)?;
    g.scale(k, k);
    g.translate(margin, margin);
    g.set_line_join(cairo::LineJoin::Round);
    g.set_source_rgba(color.0, color.1, color.2, 0.16 * strength);
    g.move_to(-shift, 0.0);
    pangocairo::functions::layout_path(&g, layout);
    for width in [0.62, 0.48, 0.36, 0.25, 0.15] {
        g.set_line_width(line * width);
        g.stroke_preserve()?;
    }
    cr.save()?;
    cr.translate(-margin, -margin);
    cr.scale(1.0 / k, 1.0 / k);
    cr.set_source_surface(&small, 0.0, 0.0)?;
    cr.paint()?;
    cr.restore()
}

/// Draws the title on a picture of `w` by `h` as it is `t` after its start.
pub fn draw(cr: &cairo::Context, title: &Title, w: f64, h: f64, t: Ns) -> Result<(), cairo::Error> {
    if title.text.trim().is_empty() || t >= title.duration {
        return Ok(());
    }
    let (t, dur) = (secs(t), secs(title.duration));
    let layout = layout(cr, title, w, h);
    let area = area_of(&layout, title, w, h);
    let letters = letters(&layout, &title.text);
    let Some(first) = letters.first() else {
        return Ok(());
    };
    let (n, words) = (first.place.letters, first.place.words);
    let line = title.size * h;
    let pose = whole_pose(title.effect, t, dur, n, words);
    if pose.alpha <= 0.0 || pose.scale <= 0.001 {
        return Ok(());
    }

    cr.save()?;
    // Slides travel from just off the left edge to just off the right one.
    let margin = line * 0.2;
    let dx = if pose.dx < 0.0 {
        pose.dx * (area.x + area.w + margin)
    } else {
        pose.dx * (w - area.x + margin)
    };
    let dy = if title.effect == Effect::Credits {
        // From below the picture to above it, whatever the title's place.
        let (from, to) = (h + margin, -area.h - margin);
        from + (to - from) * (t / dur) - area.y
    } else {
        pose.dy * line
    };
    let (cx, cy) = (area.x + area.w / 2.0, area.y + area.h / 2.0);
    cr.translate(cx + dx, cy + dy);
    cr.scale(pose.scale, pose.scale);
    cr.translate(-area.w / 2.0, -area.h / 2.0);
    // From here on, (0, 0) is the top left of the text. The layout itself is
    // wider than the text: it is centred in the width lines may use.
    let shift = layout.extents().1.x() as f64 / pango::SCALE as f64;
    let faded = pose.alpha < 1.0;
    if faded {
        cr.push_group();
    }

    let one = pangocairo::functions::create_layout(cr);
    one.set_font_description(layout.font_description().as_ref());
    exact(&one);

    // Runs `paint` for each letter, with (0, 0) at its left end on the line.
    let each = |paint: &dyn Fn(&Pose) -> Result<(), cairo::Error>| {
        for l in &letters {
            let p = letter_pose(title.effect, t, dur, l.place);
            if p.alpha <= 0.0 {
                continue;
            }
            cr.save()?;
            // Letters grow from their middle, about a third of a line up.
            let up = line * 0.35;
            cr.translate(l.x - shift + l.w / 2.0, l.base - up + p.dy * line);
            cr.scale(p.scale * p.width(), p.scale);
            if p.turn != 0.0 {
                cr.rotate(p.turn * std::f64::consts::TAU);
            }
            cr.translate(-l.w / 2.0, up);
            one.set_text(&l.text);
            paint(&p)?;
            cr.restore()?;
        }
        Ok::<(), cairo::Error>(())
    };
    let base_line = || one.baseline() as f64 / pango::SCALE as f64;
    let outline = |width: f64| {
        cr.new_path();
        cr.move_to(0.0, -base_line());
        pangocairo::functions::layout_path(cr, &one);
        cr.set_line_width(width);
        cr.set_line_join(cairo::LineJoin::Round);
        cr.stroke()
    };

    let color = rgb(title.color);
    // Everything behind the letters first, so no letter's edge covers the
    // letter beside it.
    if title.edge {
        each(&|p| {
            cr.translate(line * 0.035, line * 0.045);
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.45 * p.alpha);
            outline(line * 0.1)
        })?;
        each(&|p| {
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.9 * p.alpha);
            outline(line * 0.075)
        })?;
    }
    if title.effect == Effect::Neon {
        // Soft glow, breathing slowly.
        let glow = 0.75 + 0.25 * (t * 3.0).sin();
        draw_glow(cr, &layout, area, shift, line, color, glow)?;
    }

    // Colours that run across the whole title.
    let across: Option<cairo::LinearGradient> = match title.effect {
        Effect::Rainbow => {
            let g = cairo::LinearGradient::new(0.0, 0.0, area.w.max(line), 0.0);
            for i in 0..=12 {
                let f = i as f64 / 12.0;
                let c = hue(f - t * 0.35);
                g.add_color_stop_rgb(f, c.0, c.1, c.2);
            }
            Some(g)
        }
        Effect::Shine => {
            // The glint crosses in the first part of every 2.4 seconds.
            let u = (t % 2.4) / 1.1;
            let half = line * 0.7;
            let at = -2.0 * half + u * (area.w + 4.0 * half);
            let g = cairo::LinearGradient::new(at - half, 0.0, at + half, half * 0.6);
            let dull = mix(color, (0.0, 0.0, 0.0), 0.3);
            let bright = mix(color, (1.0, 1.0, 1.0), 0.85);
            g.add_color_stop_rgb(0.0, dull.0, dull.1, dull.2);
            g.add_color_stop_rgb(0.5, bright.0, bright.1, bright.2);
            g.add_color_stop_rgb(1.0, dull.0, dull.1, dull.2);
            Some(g)
        }
        _ => None,
    };
    let fill = if title.effect == Effect::Neon {
        mix(color, (1.0, 1.0, 1.0), 0.7)
    } else {
        color
    };
    if let Some(g) = &across {
        // Fixed to the title here, before each letter's own movement.
        cr.set_source(g)?;
    }
    each(&|p| {
        if across.is_none() {
            // Letters turned away from the front catch less light.
            let fill = mix((0.0, 0.0, 0.0), fill, 0.5 + 0.5 * p.width().abs());
            cr.set_source_rgba(fill.0, fill.1, fill.2, p.alpha);
        }
        cr.move_to(0.0, -base_line());
        pangocairo::functions::show_layout(cr, &one);
        Ok(())
    })?;

    if title.effect == Effect::Typewriter {
        let arrive = in_time(title.effect, n, words, dur);
        let typed = letters
            .iter()
            .rfind(|l| letter_pose(title.effect, t, dur, l.place).alpha > 0.0);
        let typing = t < arrive;
        let on = typing || ((t - arrive) * 2.5) as i64 % 2 == 1;
        if let Some(l) = typed
            && on
            && t < arrive + CURSOR_STAYS
        {
            cr.set_source_rgb(color.0, color.1, color.2);
            cr.rectangle(
                l.x - shift + l.w + line * 0.06,
                l.base - line * 0.75,
                line * 0.07,
                line * 0.9,
            );
            cr.fill()?;
        }
    }

    if faded {
        cr.pop_group_to_source()?;
        cr.paint_with_alpha(pose.alpha)?;
    }
    cr.restore()
}

/// The title's band as video pixels (BGRA, see-through background).
pub fn pixels(title: &Title, w: u32, h: u32, band: (i32, i32), t: Ns) -> Option<Vec<u8>> {
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, w as i32, band.1).ok()?;
    {
        let cr = cairo::Context::new(&surface).ok()?;
        cr.translate(0.0, -band.0 as f64);
        draw(&cr, title, w as f64, h as f64, t).ok()?;
    }
    surface.flush();
    // Rows of 4-byte pixels need no padding in Cairo.
    let mut data = surface.data().ok()?.to_vec();
    // Cairo stores colours already multiplied by their opacity; video doesn't.
    for p in data.chunks_exact_mut(4) {
        let px = u32::from_ne_bytes([p[0], p[1], p[2], p[3]]);
        let a = px >> 24;
        if a == 0 {
            continue;
        }
        let un = |c: u32| {
            if a == 255 {
                c as u8
            } else {
                ((c * 255 + a / 2) / a).min(255) as u8
            }
        };
        let (r, g, b) = ((px >> 16) & 0xff, (px >> 8) & 0xff, px & 0xff);
        p.copy_from_slice(&[un(b), un(g), un(r), a as u8]);
    }
    Some(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn title(effect: Effect) -> Title {
        Title {
            text: "Hello big world".into(),
            effect,
            ..Default::default()
        }
    }

    fn at(t: f64) -> Ns {
        (t * SECOND as f64) as Ns
    }

    /// Opaque-ish pixels, and the first and last row and column they are in.
    fn ink(title: &Title, t: Ns) -> (usize, [usize; 4]) {
        let (w, h) = (320, 180);
        let data = pixels(title, w, h, (0, h as i32), t).unwrap();
        let mut n = 0;
        let mut b = [usize::MAX, 0, usize::MAX, 0];
        for (i, p) in data.chunks_exact(4).enumerate() {
            if p[3] > 40 {
                let (x, y) = (i % w as usize, i / w as usize);
                n += 1;
                b = [b[0].min(y), b[1].max(y), b[2].min(x), b[3].max(x)];
            }
        }
        (n, b)
    }

    #[test]
    fn every_effect_shows_its_text_and_has_a_clear_background() {
        for e in Effect::ALL {
            let t = title(e);
            let (n, _) = ink(&t, t.settled_at());
            assert!(n > 800, "{e:?} shows only {n} pixels");
            assert!(n < 320 * 180 / 2, "{e:?} covers the picture: {n}");
            // Gone once its time is up.
            assert_eq!(ink(&t, t.duration).0, 0, "{e:?}");
        }
    }

    #[test]
    fn effects_stay_inside_their_band() {
        for e in Effect::ALL {
            for y in [0.0, 0.2, 0.5, 0.8, 1.0] {
                let t = Title { y, ..title(e) };
                let (top, height) = band(&t, 320, 180);
                assert!(top % 2 == 0 && height % 2 == 0);
                for i in 0..40 {
                    let (n, b) = ink(&t, t.duration * i / 40);
                    if n > 0 {
                        assert!(
                            b[0] as i32 >= top && (b[1] as i32) < top + height,
                            "{e:?} at {i}/40: rows {}-{} outside {top}+{height}",
                            b[0],
                            b[1]
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn effects_move_as_described() {
        let count = |e, t| ink(&title(e), at(t)).0;
        // Typed out bit by bit; dropped in one by one; word by word.
        for e in [Effect::Typewriter, Effect::DropLetters, Effect::Words] {
            assert!(count(e, 0.35) > 0, "{e:?}");
            assert!(count(e, 0.35) * 3 < count(e, 2.5) * 2, "{e:?}");
        }
        let left = |t| ink(&title(Effect::Slide), at(t)).1[2];
        assert!(left(0.15) < left(2.0) && left(3.9) > left(2.0));
        let top = |t| ink(&title(Effect::Credits), at(t)).1[0];
        assert!(top(1.0) > top(2.0) && top(2.0) > top(3.0));
        // Fades are partly see-through.
        assert!(count(Effect::Fade, 0.02) == 0 && count(Effect::Fade, 3.98) == 0);
    }

    #[test]
    fn turning_letters_wait_to_be_read() {
        let place = |letter, letters, words| Place {
            letter,
            letters,
            word: 0,
            words,
        };
        for e in [Effect::SpinLetters, Effect::DoorLetters] {
            // Letters, words, seconds shown, and the least seconds of pause.
            for (n, words, dur, pause) in [(13, 3, 4.0, 1.5), (60, 11, 8.0, 3.8), (5, 1, 2.0, 0.8)]
            {
                let pose = |t: f64, i| letter_pose(e, t, dur, place(i, n, words));
                let still = |t: f64| (0..n).all(|i| pose(t, i) == REST);
                let steps = (dur * 100.0) as usize;
                let waits = (0..steps).filter(|&i| still(i as f64 / 100.0)).count();
                let waits = waits as f64 / 100.0;
                assert!(
                    waits >= pause,
                    "{e:?}: {n} letters in {dur} s wait only {waits} s"
                );
                // They turn on the way in, and the first one leaves first.
                let turned = |t, i| pose(t, i).turn + pose(t, i).door;
                assert!(turned(0.1, 0) < -0.1, "{e:?}");
                let late = dur - 0.25;
                assert!(turned(late, 0) > 0.1, "{e:?}");
                assert!(turned(late, 0) > turned(late, n - 1), "{e:?}");
            }
            // While they wait they look like any other title.
            let shot = |e| pixels(&title(e), 320, 180, (0, 180), at(2.0)).unwrap();
            assert!(shot(e) == shot(Effect::Plain), "{e:?}");
        }
        // A door shows its back halfway round, and is thin from the side.
        let door = |door| Pose { door, ..REST }.width();
        assert_eq!((door(0.0), door(0.5)), (1.0, -1.0));
        assert!(door(0.25).abs() < 0.03 && door(0.25) != 0.0);
    }

    #[test]
    fn a_still_title_does_not_change() {
        for e in Effect::ALL {
            let t = title(e);
            let still: Vec<Ns> = (0..40)
                .map(|i| t.duration * i / 40)
                .filter(|&m| is_still(&t, m))
                .collect();
            let all: Vec<_> = still
                .iter()
                .map(|&m| pixels(&t, 320, 180, (0, 180), m).unwrap())
                .collect();
            assert!(all.windows(2).all(|p| p[0] == p[1]), "{e:?}");
        }
    }

    #[test]
    fn odd_text_does_not_crash() {
        for text in ["", " ", "\n", "a\n\nb", "é👍🏽 ñ", "שלום", "  x  y ", "🎬"] {
            for e in Effect::ALL {
                let t = Title {
                    text: text.into(),
                    ..title(e)
                };
                band(&t, 320, 180);
                for i in 0..10 {
                    pixels(&t, 320, 180, (0, 180), t.duration * i / 10).unwrap();
                }
            }
        }
        let l = layout(&scratch(), &title(Effect::Fade), 320.0, 180.0);
        let all = letters(&l, "Hello big world");
        assert_eq!(all.len(), 13);
        assert_eq!((all[0].place.word, all[12].place.word), (0, 2));
        assert_eq!(all[5].text, "b");
    }

    #[test]
    fn size_and_place_are_the_same_on_any_picture() {
        let t = Title {
            x: 0.3,
            y: 0.8,
            ..title(Effect::Fade)
        };
        let (a, b) = (text_area(&t, 320.0, 180.0), text_area(&t, 1920.0, 1080.0));
        for (s, l) in [(a.x, b.x), (a.y, b.y), (a.w, b.w), (a.h, b.h)] {
            assert!((s * 6.0 - l).abs() < 8.0, "{a:?} {b:?}");
        }
    }
}
