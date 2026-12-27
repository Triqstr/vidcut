//! Drawing the timeline and working out what a click landed on.

use std::collections::HashMap;
use std::rc::Rc;

use gtk::cairo;

use crate::effects;
use crate::model::{Clip, Lane, Model, Ns, SECOND, Side, format_time};
use crate::speech;
use crate::titles::Title;
use crate::volume::{Waveform, block_index as peak_index, db_label};

pub const LABEL_W: f64 = 72.0;
pub const RULER_H: f64 = 24.0;
pub const LANE_H: f64 = 54.0;
/// The Titles track, above the others, when no titles overlap.
pub const TITLES_H: f64 = 34.0;
/// Overlapping titles get a row each, high enough to read and click. The
/// track grows for them, up to this many rows; then the rows get thinner.
const TITLE_ROW_H: f64 = 26.0;
const TITLE_ROWS: usize = 6;
const PAD: f64 = 4.0;

pub const MIN_PPS: f64 = 0.5;
pub const MAX_PPS: f64 = 600.0;
/// Space after the end when the whole edit is fitted in the window.
const END_ROOM: f64 = 40.0;

/// Height of the whole timeline, with a Titles track of `titles_h`.
pub fn height(titles_h: f64) -> i32 {
    (RULER_H + titles_h + LANE_H * Lane::ALL.len() as f64 + PAD) as i32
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
    pub peaks: HashMap<usize, Rc<Waveform>>,
    /// Clip whose loudness other clips are matched to.
    pub volume_ref: Option<u64>,
    /// Cover box selected on the picture, and one being dragged.
    pub box_sel: Option<u64>,
    pub box_drag: Option<crate::window::BoxDrag>,
    /// A box being drawn around something to follow.
    pub box_draw: Option<crate::window::BoxDraw>,
    /// Title selected, and one being dragged on the picture.
    pub title_sel: Option<u64>,
    /// Height of the Titles track (see `titles_height`).
    pub titles_h: f64,
    /// Clicks on titles on the picture: when the last one was, and the title
    /// that was selected before it picked the one underneath.
    pub title_click: Option<std::time::Instant>,
    pub title_before: Option<u64>,
    pub title_drag: Option<crate::window::TitleDrag>,
    /// A title being dragged along the timeline: (id, how far so far), or by
    /// its right edge: (id, new length).
    pub title_moving: Option<(u64, i64)>,
    pub title_resize: Option<(u64, Ns)>,
    /// A picture whose right edge is being dragged: (clip id, new length).
    pub resize: Option<(u64, Ns)>,
    /// A fade or other transition whose handle is being dragged.
    pub fade_drag: Option<FadeDrag>,
    /// Clips being dragged along the timeline: (clip ids, how far so far).
    pub moving: Option<(Vec<u64>, i64)>,
    /// The track they are being dragged to, when it is another one.
    pub moving_to: Option<Lane>,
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
            volume_ref: None,
            box_sel: None,
            box_drag: None,
            box_draw: None,
            title_sel: None,
            titles_h: TITLES_H,
            title_click: None,
            title_before: None,
            title_drag: None,
            title_moving: None,
            title_resize: None,
            resize: None,
            fade_drag: None,
            moving: None,
            moving_to: None,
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

    /// How wide the timeline is drawn. When the whole edit fits in the window
    /// there is nothing to scroll to, so no scroll bar; otherwise there is some
    /// room after the end.
    pub fn content_width(&self, duration: Ns) -> i32 {
        let end = self.x_of(duration);
        let fitted = (end + END_ROOM).floor();
        if fitted <= self.visible_w {
            fitted as i32
        } else {
            (end + 200.0) as i32
        }
    }

    /// Is `x` on the part of the timeline that shows, when it is scrolled to
    /// `left` and `width` wide? The lane names cover the left edge.
    pub fn in_view(&self, x: f64, left: f64, width: f64) -> bool {
        x >= left + LABEL_W && x <= left + width
    }

    /// Zoom so `duration` fills the visible width.
    pub fn zoom_to_fit(&mut self, duration: Ns) {
        if duration == 0 {
            return;
        }
        let secs = duration as f64 / SECOND as f64;
        self.pps = ((self.visible_w - LABEL_W - END_ROOM) / secs).clamp(MIN_PPS, MAX_PPS);
    }

    /// The marked range, start first, if both ends are set.
    pub fn marked_range(&self) -> Option<(Ns, Ns)> {
        match (self.mark_in, self.mark_out) {
            (Some(a), Some(b)) => Some((a.min(b), a.max(b))),
            _ => None,
        }
    }
}

fn lane_top(titles_h: f64, lane: Lane) -> f64 {
    let i = Lane::ALL.iter().position(|&l| l == lane).unwrap_or(0);
    RULER_H + titles_h + LANE_H * i as f64
}

pub fn lane_at(titles_h: f64, y: f64) -> Option<Lane> {
    let top = RULER_H + titles_h;
    if y < top {
        return None;
    }
    Lane::ALL.get(((y - top) / LANE_H) as usize).copied()
}

/// The track sound goes to when dragged from `from` to height `to`: None
/// while it stays on its own. Anywhere above the MP3 track means Audio, so
/// it doesn't have to be dropped precisely.
pub fn dragged_to(titles_h: f64, from: f64, to: f64) -> Option<Lane> {
    let track = |y: f64| {
        if y < lane_top(titles_h, Lane::Music) {
            Lane::Audio
        } else {
            Lane::Music
        }
    };
    Some(track(to)).filter(|&l| l != track(from))
}

#[derive(Debug, PartialEq)]
pub enum Hit {
    Ruler(Ns),
    Clip(u64),
    Title(u64),
    Empty(Lane, Ns),
    Nothing,
}

/// The row each title has in the Titles track, and how many rows there are.
/// Titles that show at the same time are in different rows.
fn title_places(model: &Model) -> (Vec<(u64, usize)>, usize) {
    let mut titles: Vec<_> = model.titles().iter().collect();
    titles.sort_by_key(|t| (t.start, t.id));
    let mut ends: Vec<Ns> = Vec::new(); // where each row is free again
    let mut rows = Vec::new();
    for t in titles {
        let row = match ends.iter().position(|&e| e <= t.start) {
            Some(r) => r,
            None => {
                ends.push(0);
                ends.len() - 1
            }
        };
        ends[row] = t.end();
        rows.push((t.id, row));
    }
    (rows, ends.len())
}

/// How high the Titles track must be for the titles there are.
pub fn titles_height(model: &Model) -> f64 {
    match title_places(model).1 {
        0 | 1 => TITLES_H,
        n => PAD + TITLE_ROW_H * n.min(TITLE_ROWS) as f64,
    }
}

/// Where each title is drawn in the Titles track: (id, top, height).
fn title_rows(model: &Model) -> Vec<(u64, f64, f64)> {
    let (rows, n) = title_places(model);
    let h = (titles_height(model) - PAD) / n.max(1) as f64;
    rows.into_iter()
        .map(|(id, r)| (id, RULER_H + PAD / 2.0 + h * r as f64, h))
        .collect()
}

/// The title at (x, y) in the Titles track, and whether it is its right
/// edge, which changes how long it shows.
pub fn title_at(model: &Model, view: &ViewState, x: f64, y: f64) -> Option<(u64, bool)> {
    if x < view.scroll_x + LABEL_W {
        return None;
    }
    title_rows(model)
        .into_iter()
        .filter(|&(_, top, h)| y >= top && y < top + h)
        .find_map(|(id, ..)| {
            let t = model.title(id)?;
            let (x0, x1) = (view.x_of(t.start), view.x_of(t.end()));
            let edge = (x1 - x).abs() <= EDGE_GRAB && x1 - x0 > 2.0 * EDGE_GRAB;
            (edge || (x >= x0 && x < x1)).then_some((id, edge))
        })
}

/// What is at content position (x, y).
/// The picture or freeze frame whose right edge is under (x, y), if any. Dragging that
/// edge changes how long the picture shows.
pub fn image_edge_at(model: &Model, view: &ViewState, x: f64, y: f64) -> Option<u64> {
    if lane_at(view.titles_h, y) != Some(Lane::Video) || x < view.scroll_x + LABEL_W {
        return None;
    }
    model
        .clips()
        .iter()
        .filter(|c| c.lane == Lane::Video && model.is_still(c))
        .find(|c| (view.x_of(c.end()) - x).abs() <= EDGE_GRAB)
        .map(|c| c.id)
}

const EDGE_GRAB: f64 = 7.0;

/// A transition's handle being dragged: how long it was, and is now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FadeDrag {
    pub clip: u64,
    pub side: Side,
    pub from: Ns,
    pub now: Ns,
}

/// However far the timeline is zoomed out, a transition is drawn at least
/// this wide. (On a 10-minute video a true 1-second fade is 2 pixels.)
const FADE_MIN_W: f64 = 18.0;

/// One transition as it is drawn on a clip.
struct FadeMark {
    side: Side,
    /// The clip's end it belongs to, and its handle.
    edge: f64,
    handle: f64,
    /// Its name and length, and where that is written: (left, width). `None`
    /// when there is no room.
    label: Option<(String, f64, f64)>,
}

/// The transitions of a clip drawn from `x0` to `x1`.
fn fade_marks(clip: &Clip, pps: f64, x0: f64, x1: f64) -> Vec<FadeMark> {
    let w = x1 - x0;
    if w < 6.0 {
        return Vec::new();
    }
    let px = |t: Ns| t as f64 / SECOND as f64 * pps;
    let (enter, leave) = clip.transition_lens();
    // Never past each other: they share the room the clip has left.
    let sides = clip.enter.iter().chain(&clip.leave).count().max(1) as f64;
    let spare = ((w - px(enter) - px(leave)) / sides).max(0.0);
    let wide = |t: Ns| px(t) + (px(t).hypot(FADE_MIN_W) - px(t)).min(spare);
    let mut marks = Vec::new();
    // Room for the labels, between the handles.
    let mut room = w - 16.0;
    room -= clip.enter.as_ref().map_or(0.0, |_| wide(enter));
    room -= clip.leave.as_ref().map_or(0.0, |_| wide(leave));
    for (side, len) in [(Side::Start, enter), (Side::End, leave)] {
        let Some(t) = clip.transition(side) else {
            continue;
        };
        let (edge, handle) = match side {
            Side::Start => (x0, x0 + wide(len)),
            Side::End => (x1, x1 - wide(len)),
        };
        let name = match side {
            _ if t.about().key != effects::FADE => t.about().name,
            Side::Start => "Fade in",
            Side::End => "Fade out",
        };
        let text = format!("{name} {:.1} s", len as f64 / SECOND as f64);
        let text_w = text.chars().count() as f64 * 6.0 + 10.0;
        let label = (room >= text_w + 8.0).then(|| {
            room -= text_w + 8.0;
            let left = match side {
                Side::Start => handle + 8.0,
                Side::End => handle - 8.0 - text_w,
            };
            (text, left, text_w)
        });
        marks.push(FadeMark {
            side,
            edge,
            handle,
            label,
        });
    }
    marks
}

/// The transition at (x, y): its clip, which end, and whether this is its
/// handle, which changes its length when dragged.
pub fn fade_at(model: &Model, view: &ViewState, x: f64, y: f64) -> Option<(u64, Side, bool)> {
    let lane = lane_at(view.titles_h, y)?;
    if x < view.scroll_x + LABEL_W {
        return None;
    }
    let mut best: Option<(f64, (u64, Side, bool))> = None;
    for c in model.clips().iter().filter(|c| c.in_lane(lane)) {
        let (x0, x1) = (view.x_of(c.start), view.x_of(c.end()));
        if x < x0 || x > x1 {
            continue;
        }
        for m in fade_marks(c, view.pps, x0, x1) {
            let off = (x - m.handle).abs();
            let on_handle = off <= EDGE_GRAB;
            let on_label = m
                .label
                .is_some_and(|(_, left, w)| x >= left && x <= left + w);
            let inside = x >= m.edge.min(m.handle) && x <= m.edge.max(m.handle);
            // Where two handles meet, each side of the line has its own.
            let off = if inside { off - 0.5 } else { off };
            if (on_handle || on_label || inside) && best.is_none_or(|(d, _)| off < d) {
                best = Some((off, (c.id, m.side, on_handle)));
            }
        }
    }
    best.map(|b| b.1)
}

/// How close (in pixels) a dragged clip must come to something to snap to it.
const SNAP_PX: f64 = 8.0;

/// Adjusts a drag of `ids` by `delta` so their edges snap to the start of
/// the timeline, the red line, the marks or the edges of other clips when close.
pub fn snap_delta(model: &Model, view: &ViewState, ids: &[u64], delta: i64) -> i64 {
    let edges: Vec<Ns> = model
        .clips()
        .iter()
        .filter(|c| ids.contains(&c.id))
        .flat_map(|c| [c.start, c.end()])
        .collect();
    snap_edges(model, view, ids, &edges, delta)
}

/// The same for the edges of anything else, such as a title.
pub fn snap_edges(model: &Model, view: &ViewState, ids: &[u64], edges: &[Ns], delta: i64) -> i64 {
    let mut targets: Vec<Ns> = vec![0, view.playhead];
    targets.extend(view.mark_in);
    targets.extend(view.mark_out);
    for c in model.clips().iter().filter(|c| !ids.contains(&c.id)) {
        targets.push(c.start);
        targets.push(c.end());
    }
    let reach = SNAP_PX / view.pps * SECOND as f64;
    let mut best: Option<(f64, i64)> = None;
    for &edge in edges {
        let moved = edge as i64 + delta;
        for &t in &targets {
            let off = t as i64 - moved;
            let dist = (off as f64).abs();
            if dist <= reach && best.is_none_or(|(d, _)| dist < d) {
                best = Some((dist, off));
            }
        }
    }
    delta + best.map(|(_, off)| off).unwrap_or(0)
}

pub fn hit(model: &Model, view: &ViewState, x: f64, y: f64) -> Hit {
    let t = view.t_of(x);
    if y < RULER_H {
        return Hit::Ruler(t);
    }
    if x < view.scroll_x + LABEL_W {
        return Hit::Nothing;
    }
    if let Some((id, _)) = title_at(model, view, x, y) {
        return Hit::Title(id);
    }
    let Some(lane) = lane_at(view.titles_h, y) else {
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
        cr.rectangle(0.0, lane_top(v.titles_h, lane), width, LANE_H);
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
        let y = lane_top(v.titles_h, lane) + PAD;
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
            if dragged_to_other(v, clip).is_none() {
                draw_clip(cr, model, v, lane, clip, left, right);
            }
        }
    }
    // Clips on their way to another track are drawn there, over the rest.
    for clip in model.clips() {
        if let Some(lane) = dragged_to_other(v, clip) {
            draw_clip(cr, model, v, lane, clip, left, right);
        }
    }

    for (id, top, h) in title_rows(model) {
        if let Some(t) = model.title(id) {
            draw_title(cr, v, t, top, h);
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
        cr.rectangle(
            left,
            lane_top(v.titles_h, lane) + PAD,
            4.0,
            LANE_H - 2.0 * PAD,
        );
        cr.fill().ok();
        rgb(cr, 0xdddddd, 1.0);
        cr.move_to(left + 12.0, lane_top(v.titles_h, lane) + LANE_H / 2.0 + 4.0);
        cr.show_text(lane.name()).ok();
    }
    rgb(cr, TITLE_COLOR, 1.0);
    cr.rectangle(left, RULER_H + PAD / 2.0, 4.0, v.titles_h - PAD);
    cr.fill().ok();
    rgb(cr, 0xdddddd, 1.0);
    cr.move_to(left + 12.0, RULER_H + v.titles_h / 2.0 + 4.0);
    cr.show_text("Titles").ok();
    rgb(cr, 0x1f1f1f, 1.0);
    cr.rectangle(left, 0.0, LABEL_W, RULER_H);
    cr.fill().ok();
}

/// Colour of a group's band; groups after the sixth reuse the colours.
fn group_color(group: u64) -> u32 {
    const COLORS: [u32; 6] = [0xffd84d, 0x5ce1e6, 0xff6fb5, 0x9be564, 0xb48cff, 0xff9f43];
    COLORS[(group as usize + COLORS.len() - 1) % COLORS.len()]
}

/// Fades and their handles.
const FADE_COLOR: u32 = 0xffe27a;

const TITLE_COLOR: u32 = 0xc2487a;

fn draw_title(cr: &cairo::Context, v: &ViewState, t: &Title, top: f64, h: f64) {
    let start = match v.title_moving {
        Some((id, delta)) if id == t.id => (t.start as i64 + delta).max(0) as Ns,
        _ => t.start,
    };
    let duration = match v.title_resize {
        Some((id, len)) if id == t.id => len,
        _ => t.duration,
    };
    let (x0, x1) = (v.x_of(start), v.x_of(start + duration));
    if x1 < v.scroll_x || x0 > v.scroll_x + v.visible_w {
        return;
    }
    let selected = v.title_sel == Some(t.id);
    let w = (x1 - x0 - 1.0).max(1.0);
    rounded(cr, x0 + 0.5, top + 1.0, w, h - 2.0, 4.0);
    rgb(cr, TITLE_COLOR, if selected { 1.0 } else { 0.75 });
    cr.fill_preserve().ok();
    rgb(cr, if selected { 0xffffff } else { 0x000000 }, 0.9);
    cr.set_line_width(if selected { 2.0 } else { 1.0 });
    cr.stroke().ok();

    cr.save().ok();
    cr.rectangle(x0, top, (w - 12.0).max(0.0), h);
    cr.clip();
    rgb(cr, 0xffffff, 0.95);
    let size = (h * 0.6).clamp(6.0, 11.0);
    cr.set_font_size(size);
    cr.move_to(
        x0.max(v.scroll_x + LABEL_W) + 6.0,
        top + h / 2.0 + size * 0.36,
    );
    cr.show_text(&format!("{}  ({})", t.label(), t.effect.about().0))
        .ok();
    cr.restore().ok();

    // Grip on the right edge: drag it to change the length.
    if w > 14.0 {
        rgb(cr, 0xffffff, 0.8);
        cr.set_line_width(1.0);
        let reach = (h / 2.0 - 4.0).clamp(1.0, 7.0);
        for dx in [5.5, 8.5] {
            cr.move_to(x1 - dx, top + h / 2.0 - reach);
            cr.line_to(x1 - dx, top + h / 2.0 + reach);
        }
        cr.stroke().ok();
    }
}

fn dragged_to_other(v: &ViewState, clip: &Clip) -> Option<Lane> {
    let (ids, _) = v.moving.as_ref()?;
    v.moving_to.filter(|_| ids.contains(&clip.id))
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
    // While a fade's handle is dragged, the clip shows the new length.
    let mut dragged = None;
    if let Some(d) = v.fade_drag.filter(|d| d.clip == clip.id) {
        let mut c = clip.clone();
        c.set_transition_len(d.side, d.now);
        dragged = Some(c);
    }
    let clip = dragged.as_ref().unwrap_or(clip);
    let duration = match v.resize {
        Some((id, len)) if id == clip.id => len,
        _ => clip.duration,
    };
    let image = model.is_still(clip);
    let start = match &v.moving {
        Some((ids, delta)) if ids.contains(&clip.id) => (clip.start as i64 + delta).max(0) as Ns,
        _ => clip.start,
    };
    let x0 = v.x_of(start);
    let x1 = v.x_of(start + duration);
    if x1 < left || x0 > right {
        return;
    }
    let y = lane_top(v.titles_h, lane) + PAD;
    let h = LANE_H - 2.0 * PAD;
    let w = (x1 - x0 - 1.0).max(1.0);
    let selected = v.selection.contains(&clip.id);
    let color = if image { 0xc77a2e } else { lane_color(lane) };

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

    // Grouped clips get a coloured band along the bottom, one colour per group.
    if let Some(g) = clip.group {
        rgb(cr, group_color(g), 1.0);
        cr.rectangle(x0 + 2.5, y + h - 6.0, (w - 4.0).max(1.0), 4.0);
        cr.fill().ok();
    }

    // Waveform for sound lanes.
    if lane != Lane::Video
        && let Some(peaks) = v.peaks.get(&clip.source)
    {
        let gains = model.music_gains(clip);
        let mid = y + h / 2.0 + 4.0;
        let amp = h / 2.0 - 8.0;
        rgb(cr, 0xffffff, 0.45);
        cr.set_line_width(1.0);
        let a = x0.max(left).ceil() as i64;
        let b = x1.min(right).floor() as i64;
        for px in a..b {
            let t0 = clip.inpoint + clip.source_offset(v.t_of(px as f64).saturating_sub(start));
            let t1 =
                clip.inpoint + clip.source_offset(v.t_of(px as f64 + 1.0).saturating_sub(start));
            let (i0, i1) = (peak_index(t0), peak_index(t1).max(peak_index(t0) + 1));
            let p = peaks
                .peaks
                .get(i0..i1.min(peaks.peaks.len()))
                .and_then(|s| s.iter().copied().reduce(f32::max))
                .unwrap_or(0.0) as f64;
            // Louder or quieter as the clip's volume says.
            let into = v.t_of(px as f64).saturating_sub(start);
            let dip = gains.as_ref().map_or(1.0, |g| speech::at(g, into));
            let p = (p * clip.volume * clip.fade_at(into) * dip).min(1.0);
            cr.move_to(px as f64 + 0.5, mid - p * amp);
            cr.line_to(px as f64 + 0.5, mid + p * amp + 0.5);
        }
        cr.stroke().ok();
    }

    // Fades and other transitions: a dark wedge at the start or end, with a
    // handle to drag and, where there is room, what it is and how long.
    for m in fade_marks(clip, v.pps, x0 + 0.5, x0 + 0.5 + w) {
        cr.move_to(m.edge, y);
        cr.line_to(m.handle, y);
        cr.line_to(m.edge, y + h);
        cr.close_path();
        rgb(cr, 0x000000, 0.65);
        cr.fill().ok();
        cr.move_to(m.edge, y + h);
        cr.line_to(m.handle, y);
        cr.move_to(m.handle, y);
        cr.line_to(m.handle, y + h);
        rgb(cr, FADE_COLOR, 1.0);
        cr.set_line_width(1.5);
        cr.stroke().ok();
        let grab = y + h / 2.0 + 6.0;
        cr.arc(m.handle, grab, 5.0, 0.0, std::f64::consts::TAU);
        rgb(cr, FADE_COLOR, 1.0);
        cr.fill_preserve().ok();
        rgb(cr, 0x000000, 0.8);
        cr.set_line_width(1.0);
        cr.stroke().ok();
        // A linked video says it once, on the picture.
        if let Some((text, at, text_w)) = m.label.filter(|_| !clip.linked || lane == Lane::Video) {
            rounded(cr, at, grab - 8.0, text_w, 16.0, 4.0);
            rgb(cr, 0x000000, 0.6);
            cr.fill().ok();
            rgb(cr, FADE_COLOR, 1.0);
            cr.set_font_size(11.0);
            cr.move_to(at + 5.0, grab + 4.0);
            cr.show_text(&text).ok();
        }
    }

    // Name, clipped to the clip.
    cr.save().ok();
    cr.rectangle(x0, y, w, h);
    cr.clip();
    let mut name = match clip.group {
        Some(g) => format!("[Group {g}]  {}", model.sources[clip.source].file_name()),
        None => model.sources[clip.source].file_name(),
    };
    if clip.linked {
        name.push_str("  (linked)");
    }
    if (clip.speed - 1.0).abs() > 1e-6 {
        name.push_str(&format!("  ({}×)", speed_label(clip.speed)));
    }
    if (clip.volume - 1.0).abs() > 1e-6 && clip.in_lane(lane) && lane != Lane::Video {
        name.push_str(&format!("  ({})", db_label(clip.volume)));
    }
    if clip.under_speech.is_some() {
        name.push_str("  (quieter under speech)");
    }
    if v.volume_ref == Some(clip.id) && lane != Lane::Video {
        name.push_str("  ★ volume reference");
    }
    if lane == Lane::Video {
        if clip.crop.is_some() {
            name.push_str("  (zoomed)");
        }
        if let Some(look) = clip.look.as_deref().and_then(effects::find_look) {
            name.push_str(&format!("  ({})", look.name));
        }
    }
    if image {
        let what = if clip.freeze.is_some() {
            "freeze frame, "
        } else {
            ""
        };
        name.push_str(&format!("  ({what}{})", format_time(duration)));
    }
    rgb(cr, 0xffffff, 0.95);
    cr.set_font_size(11.0);
    cr.move_to(x0.max(left + LABEL_W) + 6.0, y + 14.0);
    cr.show_text(&name).ok();
    cr.restore().ok();

    // Pictures get a grip on the right edge: drag it to change the length.
    if image && w > 14.0 {
        rgb(cr, 0xffffff, 0.8);
        cr.set_line_width(1.0);
        for dx in [5.5, 8.5] {
            cr.move_to(x1 - dx, y + h / 2.0 - 7.0);
            cr.line_to(x1 - dx, y + h / 2.0 + 7.0);
        }
        cr.stroke().ok();
    }
}

/// 2.0 -> "2", 0.75 -> "0.75", 1.5 -> "1.5".
pub fn speed_label(speed: f64) -> String {
    let s = format!("{speed:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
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
            image: false,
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
        let lane_y = |l| lane_top(TITLES_H, l) + LANE_H / 2.0;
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
    fn titles_have_their_own_track() {
        let mut m = model();
        let title = |start| Title {
            text: "Hi".into(),
            start: start * SECOND,
            duration: 4 * SECOND,
            ..Default::default()
        };
        let a = m.add_title(title(0)).unwrap();
        let v = ViewState {
            pps: 10.0,
            ..Default::default()
        };
        let y = RULER_H + TITLES_H / 2.0;
        assert_eq!(hit(&m, &v, LABEL_W + 20.0, y), Hit::Title(a));
        assert_eq!(hit(&m, &v, LABEL_W + 60.0, y), Hit::Nothing);
        assert_eq!(title_at(&m, &v, LABEL_W + 38.0, y), Some((a, true)));
        // One that overlaps goes below it, and the track grows, so that both
        // are easy to read and click.
        let b = m.add_title(title(2)).unwrap();
        let x = LABEL_W + 25.0;
        let v = ViewState {
            titles_h: titles_height(&m),
            ..v
        };
        assert!(title_rows(&m).iter().all(|r| r.2 >= 24.0));
        assert_eq!(hit(&m, &v, x, RULER_H + 10.0), Hit::Title(a));
        assert_eq!(hit(&m, &v, x, RULER_H + 40.0), Hit::Title(b));
        // The other tracks are lower now.
        let video = lane_top(v.titles_h, Lane::Video) + 20.0;
        assert_eq!(hit(&m, &v, x, video), Hit::Clip(m.clips()[0].id));
        // Many at once still stay inside the track.
        for _ in 0..10 {
            m.add_title(title(2)).unwrap();
        }
        let bottom = RULER_H + titles_height(&m);
        assert!(title_rows(&m).iter().all(|r| r.1 + r.2 <= bottom));
        // Back to normal when they no longer overlap.
        while m.titles().len() > 1 {
            let id = m.titles()[1].id;
            m.delete_title(id).unwrap();
        }
        assert_eq!(titles_height(&m), TITLES_H);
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

    #[test]
    fn scroll_bar_only_when_there_is_more_to_see() {
        for (window, minutes) in [(1360.0, 40), (1920.0, 40), (1111.0, 7), (900.0, 1)] {
            let mut v = ViewState {
                visible_w: window,
                ..Default::default()
            };
            let long = minutes * 60 * SECOND;
            v.zoom_to_fit(long);
            assert!(v.content_width(long) as f64 <= window, "fits: no bar");
            v.pps *= 1.5;
            assert!(v.content_width(long) as f64 > window, "zoomed in: bar");
            v.pps /= 1.5;
            v.visible_w = window - 100.0;
            assert!(v.content_width(long) as f64 > v.visible_w, "narrower: bar");
        }
    }

    #[test]
    fn red_line_behind_the_lane_names_is_not_in_view() {
        let v = ViewState::default();
        assert!(v.in_view(500.0, 300.0, 1000.0));
        assert!(v.in_view(300.0 + LABEL_W, 300.0, 1000.0));
        assert!(!v.in_view(301.0, 300.0, 1000.0));
        assert!(!v.in_view(1301.0, 300.0, 1000.0));
    }

    #[test]
    fn dragged_clips_snap_to_edges_and_red_line() {
        let mut m = model(); // video 0-10 s
        let mp3 = m.add_source(Source {
            path: PathBuf::from("/tmp/b.mp3"),
            uri: "file:///tmp/b.mp3".into(),
            duration: 3 * SECOND,
            has_video: false,
            has_audio: true,
            video: None,
            image: false,
        });
        let song = m.append(mp3).unwrap(); // 0-3 s
        let v = ViewState {
            pps: 10.0, // 8 px = 0.8 s
            playhead: 6 * SECOND,
            ..Default::default()
        };
        let s = SECOND as i64;
        // Start lands 0.5 s from the red line: snaps onto it.
        assert_eq!(snap_delta(&m, &v, &[song], 55 * s / 10), 6 * s);
        // End lands 0.3 s past the video's end (10 s): snaps to it.
        assert_eq!(snap_delta(&m, &v, &[song], 73 * s / 10), 7 * s);
        // Nothing near: unchanged.
        assert_eq!(snap_delta(&m, &v, &[song], 2 * s), 2 * s);
    }

    /// John's case: on a long video a short fade was too thin to see.
    #[test]
    fn fades_can_be_seen_and_grabbed_at_any_zoom() {
        let mut m = model(); // 10 s
        let id = m.clips()[0].id;
        m.set_transition(&[id], Side::Start, Some("fade")).unwrap();
        m.set_transition(&[id], Side::End, Some("wipe")).unwrap();
        for pps in [2.0, 6.0, 20.0, 100.0, 600.0] {
            let v = ViewState {
                pps,
                ..Default::default()
            };
            let (x0, x1) = (v.x_of(0), v.x_of(10 * SECOND));
            let marks = fade_marks(&m.clips()[0], pps, x0, x1);
            let (a, b) = (marks[0].handle, marks[1].handle);
            assert!(a - x0 >= pps && x1 - b >= pps, "at least its true length");
            assert!(a <= b, "{pps}: they don't cross");
            assert!(a - x0 >= 9.9 && x1 - b >= 9.9, "{pps}: wide enough to see");
            if pps >= 100.0 {
                assert!(a - x0 < pps + 2.0, "true to scale when zoomed in");
            }
            // The handles work on the picture and on its linked sound.
            for lane in [Lane::Video, Lane::Audio] {
                let y = lane_top(TITLES_H, lane) + LANE_H / 2.0;
                assert_eq!(fade_at(&m, &v, a - 1.0, y), Some((id, Side::Start, true)));
                assert_eq!(fade_at(&m, &v, b + 1.0, y), Some((id, Side::End, true)));
            }
            let y = lane_top(TITLES_H, Lane::Music) + LANE_H / 2.0;
            assert_eq!(fade_at(&m, &v, a, y), None);
        }
        // The middle of the clip is still the clip.
        let v = ViewState::default();
        let y = lane_top(TITLES_H, Lane::Video) + 5.0;
        assert_eq!(fade_at(&m, &v, v.x_of(5 * SECOND), y), None);
    }
}
