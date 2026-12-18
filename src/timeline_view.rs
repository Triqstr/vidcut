//! Drawing the timeline and working out what a click landed on.

use std::collections::HashMap;
use std::rc::Rc;

use gtk::cairo;

use crate::engine::peak_index;
use crate::model::{Clip, Lane, Model, Ns, SECOND, format_time};

pub const LABEL_W: f64 = 72.0;
pub const RULER_H: f64 = 24.0;
pub const LANE_H: f64 = 54.0;
const PAD: f64 = 4.0;

pub const MIN_PPS: f64 = 0.5;
pub const MAX_PPS: f64 = 600.0;

pub fn height() -> i32 {
    (RULER_H + LANE_H * Lane::ALL.len() as f64 + PAD) as i32
}

/// What the timeline shows besides the clips themselves.
pub struct ViewState {
    /// Zoom: pixels per second.
    pub pps: f64,
    /// Left edge and width of the visible part (for the lane names and waveforms).
    pub scroll_x: f64,
    pub visible_w: f64,
    pub playhead: Ns,
    pub selection: Vec<u64>,
    /// An empty stretch the user clicked on: (lane, start, end).
    pub gap: Option<(Lane, Ns, Ns)>,
    pub mark_in: Option<Ns>,
    pub mark_out: Option<Ns>,
    /// Waveform peaks per source index.
    pub peaks: HashMap<usize, Rc<Vec<f32>>>,
}

impl Default for ViewState {
    fn default() -> Self {
        ViewState {
            pps: 40.0,
            scroll_x: 0.0,
            visible_w: 800.0,
            playhead: 0,
            selection: Vec::new(),
            gap: None,
            mark_in: None,
            mark_out: None,
            peaks: HashMap::new(),
        }
    }
}

impl ViewState {
    pub fn x_of(&self, t: Ns) -> f64 {
        LABEL_W + t as f64 / SECOND as f64 * self.pps
    }

    pub fn t_of(&self, x: f64) -> Ns {
        ((x - LABEL_W).max(0.0) / self.pps * SECOND as f64) as Ns
    }

    pub fn content_width(&self, duration: Ns) -> i32 {
        (self.x_of(duration) + 200.0) as i32
    }

    /// Zoom so `duration` fills the visible width.
    pub fn zoom_to_fit(&mut self, duration: Ns) {
        if duration == 0 {
            return;
        }
        let secs = duration as f64 / SECOND as f64;
        self.pps = ((self.visible_w - LABEL_W - 40.0) / secs).clamp(MIN_PPS, MAX_PPS);
    }

    /// The marked range, start first, if both ends are set.
    pub fn marked_range(&self) -> Option<(Ns, Ns)> {
        match (self.mark_in, self.mark_out) {
            (Some(a), Some(b)) => Some((a.min(b), a.max(b))),
            _ => None,
        }
    }
}

fn lane_top(lane: Lane) -> f64 {
    let i = Lane::ALL.iter().position(|&l| l == lane).unwrap_or(0);
    RULER_H + LANE_H * i as f64
}

pub fn lane_at(y: f64) -> Option<Lane> {
    if y < RULER_H {
        return None;
    }
    Lane::ALL.get(((y - RULER_H) / LANE_H) as usize).copied()
}

#[derive(Debug, PartialEq)]
pub enum Hit {
    Ruler(Ns),
    Clip(u64),
    Empty(Lane, Ns),
    Nothing,
}

/// What is at content position (x, y).
pub fn hit(model: &Model, view: &ViewState, x: f64, y: f64) -> Hit {
    let t = view.t_of(x);
    if y < RULER_H {
        return Hit::Ruler(t);
    }
    if x < view.scroll_x + LABEL_W {
        return Hit::Nothing;
    }
    let Some(lane) = lane_at(y) else {
        return Hit::Nothing;
    };
    match model
        .clips()
        .iter()
        .find(|c| c.in_lane(lane) && c.start <= t && t < c.end())
    {
        Some(c) => Hit::Clip(c.id),
        None => Hit::Empty(lane, t),
    }
}

fn rgb(cr: &cairo::Context, hex: u32, alpha: f64) {
    let c = |s: u32| ((hex >> s) & 0xff) as f64 / 255.0;
    cr.set_source_rgba(c(16), c(8), c(0), alpha);
}

fn rounded(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -90f64.to_radians(), 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, 90f64.to_radians());
    cr.arc(x + r, y + h - r, r, 90f64.to_radians(), 180f64.to_radians());
    cr.arc(x + r, y + r, r, 180f64.to_radians(), 270f64.to_radians());
    cr.close_path();
}

fn lane_color(lane: Lane) -> u32 {
    match lane {
        Lane::Video => 0x3d6fd1,
        Lane::Audio => 0x2e9b6a,
        Lane::Music => 0x8a52c9,
    }
}

/// Picks a ruler step so labels are at least ~90 px apart.
fn ruler_step(pps: f64) -> f64 {
    const STEPS: [f64; 12] = [
        0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 300.0, 600.0,
    ];
    STEPS
        .iter()
        .copied()
        .find(|s| s * pps >= 90.0)
        .unwrap_or(1800.0)
}

pub fn draw(cr: &cairo::Context, width: f64, height: f64, model: &Model, v: &ViewState) {
    cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
    let left = v.scroll_x;
    let right = v.scroll_x + v.visible_w;

    // Background and lane stripes.
    rgb(cr, 0x2b2b2b, 1.0);
    cr.paint().ok();
    for (i, &lane) in Lane::ALL.iter().enumerate() {
        rgb(cr, if i % 2 == 0 { 0x333333 } else { 0x303030 }, 1.0);
        cr.rectangle(0.0, lane_top(lane), width, LANE_H);
        cr.fill().ok();
    }

    // Ruler.
    rgb(cr, 0x1f1f1f, 1.0);
    cr.rectangle(0.0, 0.0, width, RULER_H);
    cr.fill().ok();
    let step = ruler_step(v.pps);
    cr.set_font_size(11.0);
    cr.set_line_width(1.0);
    let first = ((v.t_of(left) as f64 / SECOND as f64) / step).floor() as i64;
    let mut k = first.max(0);
    loop {
        let secs = k as f64 * step;
        let x = v.x_of((secs * SECOND as f64) as Ns);
        if x > right {
            break;
        }
        rgb(cr, 0x8a8a8a, 1.0);
        cr.move_to(x.floor() + 0.5, RULER_H - 8.0);
        cr.line_to(x.floor() + 0.5, RULER_H);
        cr.stroke().ok();
        cr.move_to(x + 3.0, 13.0);
        cr.show_text(&format_time((secs * SECOND as f64) as Ns))
            .ok();
        k += 1;
    }

    // Marked range (I / O).
    if let Some((a, b)) = v.marked_range() {
        rgb(cr, 0x4aa3ff, 0.18);
        cr.rectangle(v.x_of(a), 0.0, v.x_of(b) - v.x_of(a), height);
        cr.fill().ok();
    }
    for (mark, label) in [(v.mark_in, "I"), (v.mark_out, "O")] {
        if let Some(t) = mark {
            let x = v.x_of(t).floor() + 0.5;
            rgb(cr, 0x4aa3ff, 1.0);
            cr.move_to(x, 0.0);
            cr.line_to(x, height);
            cr.stroke().ok();
            cr.move_to(x + 2.0, RULER_H - 2.0);
            cr.show_text(label).ok();
        }
    }

    // Selected empty space.
    if let Some((lane, a, b)) = v.gap {
        let y = lane_top(lane) + PAD;
        rgb(cr, 0xf0a030, 0.35);
        cr.rectangle(v.x_of(a), y, v.x_of(b) - v.x_of(a), LANE_H - 2.0 * PAD);
        cr.fill().ok();
        rgb(cr, 0xf0a030, 1.0);
        cr.set_dash(&[4.0, 3.0], 0.0);
        cr.rectangle(
            v.x_of(a) + 0.5,
            y + 0.5,
            v.x_of(b) - v.x_of(a) - 1.0,
            LANE_H - 2.0 * PAD - 1.0,
        );
        cr.stroke().ok();
        cr.set_dash(&[], 0.0);
    }

    // Clips.
    for &lane in &Lane::ALL {
        for clip in model.clips().iter().filter(|c| c.in_lane(lane)) {
            draw_clip(cr, model, v, lane, clip, left, right);
        }
    }

    // Playhead.
    let x = v.x_of(v.playhead).floor() + 0.5;
    rgb(cr, 0xff4040, 1.0);
    cr.set_line_width(1.5);
    cr.move_to(x, 0.0);
    cr.line_to(x, height);
    cr.stroke().ok();
    cr.move_to(x - 6.0, 0.0);
    cr.line_to(x + 6.0, 0.0);
    cr.line_to(x, 9.0);
    cr.close_path();
    cr.fill().ok();

    // Lane names stay at the left edge while scrolling.
    rgb(cr, 0x242424, 1.0);
    cr.rectangle(left, RULER_H, LABEL_W, height - RULER_H);
    cr.fill().ok();
    cr.set_font_size(12.0);
    for &lane in &Lane::ALL {
        rgb(cr, lane_color(lane), 1.0);
        cr.rectangle(left, lane_top(lane) + PAD, 4.0, LANE_H - 2.0 * PAD);
        cr.fill().ok();
        rgb(cr, 0xdddddd, 1.0);
        cr.move_to(left + 12.0, lane_top(lane) + LANE_H / 2.0 + 4.0);
        cr.show_text(lane.name()).ok();
    }
    rgb(cr, 0x1f1f1f, 1.0);
    cr.rectangle(left, 0.0, LABEL_W, RULER_H);
    cr.fill().ok();
}

fn draw_clip(
    cr: &cairo::Context,
    model: &Model,
    v: &ViewState,
    lane: Lane,
    clip: &Clip,
    left: f64,
    right: f64,
) {
    let x0 = v.x_of(clip.start);
    let x1 = v.x_of(clip.end());
    if x1 < left || x0 > right {
        return;
    }
    let y = lane_top(lane) + PAD;
    let h = LANE_H - 2.0 * PAD;
    let w = (x1 - x0 - 1.0).max(1.0);
    let selected = v.selection.contains(&clip.id);
    let color = lane_color(lane);

    rounded(cr, x0 + 0.5, y, w, h, 4.0);
    rgb(cr, color, if selected { 1.0 } else { 0.75 });
    cr.fill_preserve().ok();
    if selected {
        rgb(cr, 0xffffff, 1.0);
        cr.set_line_width(2.0);
    } else {
        rgb(cr, 0x000000, 0.5);
        cr.set_line_width(1.0);
    }
    cr.stroke().ok();

    // Waveform for sound lanes.
    if lane != Lane::Video
        && let Some(peaks) = v.peaks.get(&clip.source)
    {
        let mid = y + h / 2.0 + 4.0;
        let amp = h / 2.0 - 8.0;
        rgb(cr, 0xffffff, 0.45);
        cr.set_line_width(1.0);
        let a = x0.max(left).ceil() as i64;
        let b = x1.min(right).floor() as i64;
        for px in a..b {
            let t0 = clip.inpoint + v.t_of(px as f64).saturating_sub(clip.start);
            let t1 = clip.inpoint + v.t_of(px as f64 + 1.0).saturating_sub(clip.start);
            let (i0, i1) = (peak_index(t0), peak_index(t1).max(peak_index(t0) + 1));
            let p = peaks
                .get(i0..i1.min(peaks.len()))
                .and_then(|s| s.iter().copied().reduce(f32::max))
                .unwrap_or(0.0) as f64;
            cr.move_to(px as f64 + 0.5, mid - p * amp);
            cr.line_to(px as f64 + 0.5, mid + p * amp + 0.5);
        }
        cr.stroke().ok();
    }

    // Name, clipped to the clip.
    cr.save().ok();
    cr.rectangle(x0, y, w, h);
    cr.clip();
    let mut name = model.sources[clip.source].file_name();
    if clip.linked {
        name.push_str("  (linked)");
    }
    rgb(cr, 0xffffff, 0.95);
    cr.set_font_size(11.0);
    cr.move_to(x0.max(left + LABEL_W) + 6.0, y + 14.0);
    cr.show_text(&name).ok();
    cr.restore().ok();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Source;
    use std::path::PathBuf;

    fn model() -> Model {
        let mut m = Model::new();
        let v = m.add_source(Source {
            path: PathBuf::from("/tmp/a.mp4"),
            uri: "file:///tmp/a.mp4".into(),
            duration: 10 * SECOND,
            has_video: true,
            has_audio: true,
            video: None,
        });
        m.append(v).unwrap();
        m
    }

    #[test]
    fn hit_testing() {
        let m = model();
        let v = ViewState {
            pps: 10.0,
            ..Default::default()
        };
        let id = m.clips()[0].id;
        let lane_y = |l| lane_top(l) + LANE_H / 2.0;
        assert_eq!(hit(&m, &v, LABEL_W + 50.0, 5.0), Hit::Ruler(5 * SECOND));
        assert_eq!(
            hit(&m, &v, LABEL_W + 50.0, lane_y(Lane::Video)),
            Hit::Clip(id)
        );
        // The linked sound is the same clip.
        assert_eq!(
            hit(&m, &v, LABEL_W + 50.0, lane_y(Lane::Audio)),
            Hit::Clip(id)
        );
        assert_eq!(
            hit(&m, &v, LABEL_W + 50.0, lane_y(Lane::Music)),
            Hit::Empty(Lane::Music, 5 * SECOND)
        );
        assert_eq!(hit(&m, &v, 10.0, lane_y(Lane::Video)), Hit::Nothing);
    }

    #[test]
    fn zoom_and_coordinates() {
        let mut v = ViewState {
            visible_w: 1000.0 + LABEL_W + 40.0,
            ..Default::default()
        };
        v.zoom_to_fit(100 * SECOND);
        assert!((v.pps - 10.0).abs() < 1e-9);
        assert_eq!(v.t_of(v.x_of(42 * SECOND)), 42 * SECOND);
        assert_eq!(v.t_of(0.0), 0);
        assert_eq!(ruler_step(10.0), 10.0);
        assert_eq!(ruler_step(1000.0), 0.1);
    }
}
