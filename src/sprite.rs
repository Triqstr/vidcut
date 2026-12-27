//! Finds a small thing that moves over a background of its own, such as the
//! mouse pointer in a screen recording. Plain Rust, no GStreamer.
//!
//! In a box around a mouse pointer, most of the picture is background, which
//! stays behind when the pointer moves on. So `track.rs`, which looks for
//! everything in the box, stays behind too. Here the thing is cut out: what
//! changed in the box when the thing left it, was the thing. From then on
//! only its own pixels are looked for, where the picture changed. A pointer
//! also changes its shape (arrow, hand, text cursor): each is remembered.

use crate::track::Picture;

/// Grey levels (out of 255) that count as a real difference; a compressed
/// video is never exactly the same.
const CHANGED: u8 = 24;
/// The same for a pixel of the thing, whose edges get blurry.
const OFF: u8 = 40;
/// The biggest thing to cut out, in pixels each way.
const BIGGEST: i32 = 64;
/// The fewest pixels a thing can have.
const FEWEST: usize = 15;
/// How sure to be that a spot shows the thing: 1 is exactly.
const SURE: f32 = 0.8;
/// Changes are looked up in blocks of this many pixels.
const BLOCK: i32 = 8;
/// The same for a spot close to where it is expected.
const LIKELY: f32 = 0.66;
/// Points compared first, to skip most spots quickly.
const QUICK: usize = 32;
/// Shapes to remember.
const MOST_SHAPES: usize = 10;
/// For how many pictures after a loss to try to find out what happened.
const LOOK_BACK: usize = 150;
/// How far around a shape to look for more of it.
const AROUND: i32 = 3;

fn differs(a: u8, b: u8) -> bool {
    a.abs_diff(b) > CHANGED
}

/// A part of the picture, in pixels: from (x0, y0) up to, not including,
/// (x1, y1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl Area {
    fn width(self) -> i32 {
        self.x1 - self.x0
    }

    fn height(self) -> i32 {
        self.y1 - self.y0
    }

    fn inside(self, p: &Picture) -> Area {
        Area {
            x0: self.x0.max(0),
            y0: self.y0.max(0),
            x1: self.x1.min(p.width as i32),
            y1: self.y1.min(p.height as i32),
        }
    }

    fn middle(self) -> (f64, f64) {
        (
            (self.x0 + self.x1) as f64 / 2.0,
            (self.y0 + self.y1) as f64 / 2.0,
        )
    }
}

/// A pixel, None outside the picture.
#[inline]
fn at(p: &Picture, x: i32, y: i32) -> Option<u8> {
    let inside = x >= 0 && y >= 0 && x < p.width as i32 && y < p.height as i32;
    inside.then(|| p.data[y as usize * p.width + x as usize])
}

/// One look of the thing: its own pixels, without the background.
#[derive(Clone)]
struct Shape {
    /// (x, y, grey), counted from where the thing is.
    points: Vec<(i32, i32, u8)>,
    /// The part that the points take up.
    area: Area,
    /// Which pixels of `area`, and `AROUND` it, are points.
    mask: Vec<bool>,
    /// The same for pixels that may belong to it as well: how often they
    /// were seen, and their grey. The thing's white edge doesn't show on a
    /// white page, but it does elsewhere.
    maybe: Vec<(i8, u8)>,
    /// From where the thing is to the middle of the box around it.
    middle: (f64, f64),
    /// When it was seen last, counted in pictures.
    used: usize,
}

impl Shape {
    fn new(points: Vec<(i32, i32, u8)>, middle: Option<(f64, f64)>) -> Shape {
        let mut area = Area {
            x0: i32::MAX,
            y0: i32::MAX,
            x1: i32::MIN,
            y1: i32::MIN,
        };
        for &(x, y, _) in &points {
            area.x0 = area.x0.min(x);
            area.y0 = area.y0.min(y);
            area.x1 = area.x1.max(x + 1);
            area.y1 = area.y1.max(y + 1);
        }
        let mut shape = Shape {
            area,
            mask: Vec::new(),
            maybe: Vec::new(),
            middle: middle.unwrap_or(area.middle()),
            points,
            used: 0,
        };
        let size = ((area.width() + 2 * AROUND) * (area.height() + 2 * AROUND)) as usize;
        shape.mask = vec![false; size];
        shape.maybe = vec![(0, 0); size];
        for i in 0..shape.points.len() {
            let (x, y, _) = shape.points[i];
            let i = shape.index(x, y);
            shape.mask[i] = true;
        }
        shape
    }

    fn index(&self, x: i32, y: i32) -> usize {
        let (x, y) = (x - self.area.x0 + AROUND, y - self.area.y0 + AROUND);
        (y * (self.area.width() + 2 * AROUND) + x) as usize
    }

    /// The pixels in and around it.
    fn around(&self) -> impl Iterator<Item = (i32, i32)> + use<> {
        let a = self.area;
        (a.y0 - AROUND..a.y1 + AROUND)
            .flat_map(move |y| (a.x0 - AROUND..a.x1 + AROUND).map(move |x| (x, y)))
    }

    /// How sure it is that the thing is at (x, y), up to 1. `back` is the
    /// picture without the thing.
    fn sure(&self, now: &Picture, back: &Picture, x: i32, y: i32) -> f32 {
        let (mut seen, mut good, mut off) = (0u32, 0u32, 0u32);
        // Of the pixels that look different without the thing.
        let (mut telling, mut told) = (0u32, 0u32);
        for &(dx, dy, v) in &self.points {
            if let (Some(n), Some(b)) = (at(now, x + dx, y + dy), at(back, x + dx, y + dy)) {
                let d = n.abs_diff(v);
                seen += 1;
                good += (d <= OFF) as u32;
                off += d.min(80) as u32;
                if differs(v, b) {
                    telling += 1;
                    told += (d <= OFF && differs(n, b)) as u32;
                }
            }
        }
        let all = self.points.len() as f32;
        let n = seen as f32;
        // Partly out of the picture is fine. But it must have come: what
        // was there all along is something else.
        if n < all * 0.35 || (telling as f32) < (n * 0.15).max(8.0) {
            return 0.0;
        }
        let told = told as f32 / telling as f32;
        // New pixels that are not the thing's own.
        let a = self.area;
        let mut other = 0u32;
        for dy in a.y0..a.y1 {
            for dx in a.x0..a.x1 {
                if !self.mask[self.index(dx, dy)]
                    && let (Some(n), Some(b)) = (at(now, x + dx, y + dy), at(back, x + dx, y + dy))
                {
                    other += differs(n, b) as u32;
                }
            }
        }
        let other = other as f32 / (a.width() * a.height()) as f32;
        (good as f32 / n + told) / 2.0
            - off as f32 / n / 200.0
            - 0.1 * (1.0 - n / all)
            - 0.15 * other
    }

    /// Whether a spot is worth a closer look: how far off it is.
    #[inline]
    fn quickly(&self, now: &Picture, x: i32, y: i32, most_bad: usize) -> Option<u32> {
        let (mut bad, mut off, mut seen) = (0, 0, 0);
        for &(dx, dy, v) in self
            .points
            .iter()
            .step_by((self.points.len() / QUICK).max(1))
        {
            if let Some(n) = at(now, x + dx, y + dy) {
                let d = n.abs_diff(v);
                off += d as u32;
                seen += 1;
                bad += (d > OFF) as usize;
                if bad > most_bad {
                    return None;
                }
            }
        }
        (seen > 0).then(|| off * 100 / seen)
    }
}

/// The groups of pixels in `area` for which `is` holds. Pixels up to 2 apart
/// are in one group. The biggest come first.
fn groups(area: Area, is: impl Fn(i32, i32) -> bool) -> Vec<Vec<(i32, i32)>> {
    if area.width() <= 0 || area.height() <= 0 {
        return Vec::new();
    }
    let w = area.width();
    let index = |x: i32, y: i32| ((y - area.y0) * w + x - area.x0) as usize;
    let mut left = vec![false; (w * area.height()) as usize];
    for y in area.y0..area.y1 {
        for x in area.x0..area.x1 {
            left[index(x, y)] = is(x, y);
        }
    }
    let mut all = Vec::new();
    for y in area.y0..area.y1 {
        for x in area.x0..area.x1 {
            if !std::mem::take(&mut left[index(x, y)]) {
                continue;
            }
            let mut group = vec![(x, y)];
            let mut i = 0;
            while i < group.len() {
                let (gx, gy) = group[i];
                i += 1;
                for y in (gy - 2).max(area.y0)..(gy + 3).min(area.y1) {
                    for x in (gx - 2).max(area.x0)..(gx + 3).min(area.x1) {
                        if std::mem::take(&mut left[index(x, y)]) {
                            group.push((x, y));
                        }
                    }
                }
            }
            all.push(group);
        }
    }
    all.sort_by_key(|g| std::cmp::Reverse(g.len()));
    all
}

/// Cuts pixels out of a picture, and closes the holes: the white inside of a
/// pointer on a white page belongs to it.
fn cut_out(pixels: &[(i32, i32)], from: &Picture) -> Shape {
    let bare = Shape::new(pixels.iter().map(|&(x, y)| (x, y, 0)).collect(), None);
    let a = bare.area;
    let around = Area {
        x0: a.x0 - 1,
        y0: a.y0 - 1,
        x1: a.x1 + 1,
        y1: a.y1 + 1,
    };
    // Everything that can be reached from outside is not inside. (Only in
    // straight steps, so that a slanted edge of one pixel holds.)
    let w = around.width();
    let index = |x: i32, y: i32| ((y - around.y0) * w + x - around.x0) as usize;
    let mut outside = vec![false; (w * around.height()) as usize];
    let mut go = vec![(around.x0, around.y0)];
    while let Some((x, y)) = go.pop() {
        if x < around.x0
            || y < around.y0
            || x >= around.x1
            || y >= around.y1
            || outside[index(x, y)]
            || bare.mask[bare.index(x, y)]
        {
            continue;
        }
        outside[index(x, y)] = true;
        go.extend([(x + 1, y), (x - 1, y), (x, y + 1), (x, y - 1)]);
    }
    let points = (a.y0..a.y1)
        .flat_map(|y| (a.x0..a.x1).map(move |x| (x, y)))
        .filter(|&(x, y)| !outside[index(x, y)])
        .filter_map(|(x, y)| Some((x - a.x0, y - a.y0, at(from, x, y)?)))
        .collect();
    Shape::new(points, None)
}

/// Where to look for a shape.
#[derive(Clone, Copy, PartialEq)]
enum Look {
    Changes,
    Everywhere,
    /// Within this distance of a spot. That it is close makes it likely.
    Near(f64, f64, f64),
}

/// Looks for a shape where `now` is not like `back`, or everywhere: the best
/// spots, and how sure each is.
fn search(
    shape: &Shape,
    now: &Picture,
    back: &Picture,
    changed: &Blocks,
    look: Look,
) -> Vec<(i32, i32, f32)> {
    let a = shape.area;
    let mut spots = Vec::new();
    let (least, most_bad) = match look {
        Look::Near(..) => (LIKELY, QUICK * 2 / 5),
        _ => (SURE, QUICK / 5),
    };
    // Positions, a block at a time; also those partly outside the picture.
    let first = |start: i32| (-start - BIGGEST).div_euclid(BLOCK);
    for by in first(a.y0)..=(now.height as i32 - a.y0) / BLOCK {
        for bx in first(a.x0)..=(now.width as i32 - a.x0) / BLOCK {
            let (x, y) = (bx * BLOCK, by * BLOCK);
            let covers = Area {
                x0: x + a.x0,
                y0: y + a.y0,
                x1: x + a.x1 + BLOCK,
                y1: y + a.y1 + BLOCK,
            };
            if let Look::Near(nx, ny, reach) = look {
                let (mx, my) = (x as f64 + shape.middle.0, y as f64 + shape.middle.1);
                if (mx - nx).hypot(my - ny) > reach {
                    continue;
                }
            }
            if look != Look::Everywhere && !changed.any(covers) {
                continue;
            }
            for y in y..y + BLOCK {
                for x in x..x + BLOCK {
                    if let Some(off) = shape.quickly(now, x, y, most_bad) {
                        spots.push((off, x, y));
                    }
                }
            }
        }
    }
    spots.sort_unstable();
    spots
        .into_iter()
        .take(80)
        .map(|(_, x, y)| (x, y, shape.sure(now, back, x, y)))
        .filter(|s| s.2 >= least)
        .collect()
}

/// Which blocks of the picture changed.
struct Blocks {
    w: i32,
    h: i32,
    changed: Vec<bool>,
}

impl Blocks {
    fn new(now: &Picture, back: &Picture) -> Blocks {
        let size = BLOCK as usize;
        let (w, h) = (now.width.div_ceil(size), now.height.div_ceil(size));
        let mut changed = vec![false; w * h];
        let rows = now.data.chunks(now.width).zip(back.data.chunks(now.width));
        for (y, (now, back)) in rows.enumerate() {
            let row = &mut changed[y / size * w..][..w];
            for ((block, a), b) in row.iter_mut().zip(now.chunks(size)).zip(back.chunks(size)) {
                *block |= a.iter().zip(b).fold(false, |c, (&a, &b)| c | differs(a, b));
            }
        }
        Blocks {
            w: w as i32,
            h: h as i32,
            changed,
        }
    }

    /// The part of the picture with all changed blocks, if they are not more
    /// than this.
    fn area(&self, most: usize) -> Option<Area> {
        let mut area: Option<Area> = None;
        let mut n = 0;
        for (i, _) in self.changed.iter().enumerate().filter(|c| *c.1) {
            n += 1;
            if n > most {
                return None;
            }
            let (x, y) = (i as i32 % self.w * BLOCK, i as i32 / self.w * BLOCK);
            let a = area.get_or_insert(Area {
                x0: x,
                y0: y,
                x1: x,
                y1: y,
            });
            a.x0 = a.x0.min(x);
            a.y0 = a.y0.min(y);
            a.x1 = a.x1.max(x + BLOCK);
            a.y1 = a.y1.max(y + BLOCK);
        }
        area
    }

    fn any(&self, a: Area) -> bool {
        let (x0, x1) = (
            a.x0.max(0) / BLOCK,
            ((a.x1 - 1).div_euclid(BLOCK)).min(self.w - 1),
        );
        let (y0, y1) = (
            a.y0.max(0) / BLOCK,
            ((a.y1 - 1).div_euclid(BLOCK)).min(self.h - 1),
        );
        (y0..=y1).any(|y| (x0..=x1).any(|x| self.changed[(y * self.w + x) as usize]))
    }
}

/// The small thing, and what is known about it.
pub struct Sprite {
    shapes: Vec<Shape>,
    /// The picture without the thing, as far as it was seen.
    back: Picture,
    /// Which shape is where, if it was in the last picture.
    here: Option<(usize, i32, i32)>,
    /// The picture in which the thing was lost, and the one before it
    /// without the thing.
    lost: Option<(Picture, Picture)>,
    /// Pictures since then.
    since: usize,
    /// What `lost` was, when the thing was found with a shape that was not
    /// known before.
    again: Option<(Picture, Picture)>,
    /// Pictures looked at.
    pictures: usize,
}

impl Sprite {
    /// Whether there was a small thing in `area` of the picture `before`
    /// that is somewhere else `now`, while the background stayed.
    pub fn left(before: &Picture, now: &Picture, area: Area) -> Option<Sprite> {
        let area = area.inside(before);
        if !(0.25..1.0).contains(&still(before, now, area)) {
            return None;
        }
        let (shape, from, spots) = moved(before, now, area, None)?;
        // When the whole box moved, background and all (a list that
        // scrolls), there is no thing to cut out.
        let scrolled = spots.iter().any(|to| {
            let (mut same, mut all) = (0u32, 0u32);
            for y in area.y0..area.y1 {
                for x in area.x0..area.x1 {
                    let (dx, dy) = (x - from.0, y - from.1);
                    let a = shape.area;
                    let inside = dx >= a.x0 && dx < a.x1 && dy >= a.y0 && dy < a.y1;
                    if inside && shape.mask[shape.index(dx, dy)] {
                        continue;
                    }
                    if let (Some(b), Some(n)) = (at(before, x, y), at(now, to.0 + dx, to.1 + dy)) {
                        all += 1;
                        same += !differs(b, n) as u32;
                    }
                }
            }
            same * 20 > all * 19
        });
        if scrolled {
            return None;
        }
        Some(Sprite::new(before, now, area, shape, from))
    }

    /// Whether there was a small thing in `area` of the picture `before`
    /// that is gone `now`, wherever it went.
    pub fn gone(before: &Picture, now: &Picture, area: Area) -> Option<Sprite> {
        let area = area.inside(before);
        if !(0.5..1.0).contains(&still(before, now, area)) {
            return None;
        }
        let differ = |x: i32, y: i32| {
            let i = y as usize * now.width + x as usize;
            differs(before.data[i], now.data[i])
        };
        let groups = groups(area, differ);
        let all: usize = groups.iter().map(|g| g.len()).sum();
        let group = groups.first()?;
        if group.len() < FEWEST || group.len() * 10 < all * 9 {
            return None;
        }
        let (shape, from) = place(group, before);
        let a = shape.area;
        let whole = from.0 > area.x0
            && from.1 > area.y0
            && from.0 + a.x1 < area.x1
            && from.1 + a.y1 < area.y1;
        // Only background is left there.
        let bare = stands_out(&shape, now, from) * 3.0 < stands_out(&shape, before, from);
        (whole && bare && a.width() <= BIGGEST && a.height() <= BIGGEST)
            .then(|| Sprite::new(before, now, area, shape, from))
    }

    fn new(
        before: &Picture,
        now: &Picture,
        area: Area,
        mut shape: Shape,
        from: (i32, i32),
    ) -> Sprite {
        let middle = area.middle();
        shape.middle = (middle.0 - from.0 as f64, middle.1 - from.1 as f64);
        let mut back = before.clone();
        reveal(&mut back, now, &shape, from);
        Sprite {
            here: Some((0, from.0, from.1)),
            shapes: vec![shape],
            back,
            lost: None,
            since: 0,
            again: None,
            pictures: 0,
        }
    }

    /// Finds it in the next picture: the middle of the box around it.
    /// `going` is where that is expected.
    pub fn find(&mut self, now: &Picture, going: (f64, f64)) -> Option<(f64, f64)> {
        self.pictures += 1;
        self.again = None;
        let changed = Blocks::new(now, &self.back);
        let mut best: Option<(usize, i32, i32)> = None;
        // Most of the time it stands still.
        if let Some((i, x, y)) = self.here
            && self.shapes[i].sure(now, &self.back, x, y) > 0.93
        {
            best = self.here;
        }
        if best.is_none() {
            // Also where nothing changed, now and then: it may have come back
            // unnoticed.
            let everywhere = self.here.is_none() && self.since % 15 == 14;
            let look = if everywhere {
                Look::Everywhere
            } else {
                Look::Changes
            };
            best = self.best(now, &changed, look, going);
        }
        if best.is_none() && self.since < 5 {
            let size = self.shapes[0].area;
            let reach = 4 * size.width().max(size.height()) * (1 + self.since as i32);
            let look = Look::Near(going.0, going.1, reach as f64);
            best = self.best(now, &changed, look, going);
        }
        if best.is_none() {
            best = if self.here.is_some() {
                self.changed_shape(now, going)
            } else if self.since > 8 {
                // (`look_back` finds out more, so that goes first.)
                let found = self.only_mover(now, &changed);
                if found.is_some() && self.since <= LOOK_BACK {
                    self.again = self.lost.take();
                }
                found
            } else {
                None
            };
        }
        match best {
            Some((i, x, y)) => {
                self.lost = None;
                self.since = 0;
                self.shapes[i].used = self.pictures;
                self.learn(now, i, (x, y));
            }
            None => {
                if self.here.is_some() {
                    self.lost = Some((now.clone(), self.back.clone()));
                }
                self.since += 1;
            }
        }
        self.here = best;
        // What is around it now is background.
        let mut back = now.clone();
        if let Some((i, x, y)) = best {
            for (dx, dy) in self.shapes[i].around() {
                if let Some(v) = at(&self.back, x + dx, y + dy) {
                    back.data[(y + dy) as usize * now.width + (x + dx) as usize] = v;
                }
            }
        }
        self.back = back;
        best.map(|(i, x, y)| {
            let m = self.shapes[i].middle;
            (x as f64 + m.0, y as f64 + m.1)
        })
    }

    /// The best spot of all shapes, with a slight preference for close by.
    fn best(
        &self,
        now: &Picture,
        changed: &Blocks,
        look: Look,
        going: (f64, f64),
    ) -> Option<(usize, i32, i32)> {
        let mut best = None;
        let mut top = 0.0;
        for (i, shape) in self.shapes.iter().enumerate() {
            for (x, y, sure) in search(shape, now, &self.back, changed, look) {
                let (mx, my) = (x as f64 + shape.middle.0, y as f64 + shape.middle.1);
                let far = (mx - going.0).hypot(my - going.1) / now.width as f64;
                let score = sure - 0.1 * far.min(1.0) as f32;
                if score > top {
                    top = score;
                    best = Some((i, x, y));
                }
            }
        }
        best
    }

    /// After `find`: whether it helps to look again from where it was lost,
    /// because its shape is known now. Then this is ready for that.
    pub fn look_again(&mut self) -> bool {
        let Some((lost, back)) = self.again.take() else {
            return false;
        };
        self.back = back.clone();
        self.lost = Some((lost, back));
        self.here = None;
        self.since = 0;
        true
    }

    /// How far the thing reaches from the middle of its box, to the left,
    /// top, right and bottom.
    pub fn reach(&self) -> Option<[f64; 4]> {
        let (i, _, _) = self.here?;
        let (a, m) = (self.shapes[i].area, self.shapes[i].middle);
        Some([
            m.0 - a.x0 as f64,
            m.1 - a.y0 as f64,
            a.x1 as f64 - m.0,
            a.y1 as f64 - m.1,
        ])
    }

    /// How big the thing can be, judged by the shapes it had.
    fn fits(&self, a: Area) -> bool {
        let most = |f: fn(&Shape) -> i32| self.shapes.iter().map(f).max().unwrap_or(0) as f64;
        let (w, h) = (most(|s| s.area.width()), most(|s| s.area.height()));
        let (aw, ah) = (a.width() as f64, a.height() as f64);
        (0.2 * w..=2.0 * w).contains(&aw) && (0.4 * h..=1.7 * h).contains(&ah)
    }

    /// Adds a shape that was cut out at `from`: which one it is.
    fn add(&mut self, mut shape: Shape) -> usize {
        // Its middle goes where the first one's middle was in the box.
        let first = &self.shapes[0];
        let (a, b) = (first.area.middle(), shape.area.middle());
        shape.middle = (b.0 + first.middle.0 - a.0, b.1 + first.middle.1 - a.1);
        shape.used = self.pictures;
        if self.shapes.len() < MOST_SHAPES {
            self.shapes.push(shape);
            return self.shapes.len() - 1;
        }
        // Forget the one that was not seen for the longest time, but never
        // the first one.
        let old = (1..self.shapes.len())
            .min_by_key(|&i| self.shapes[i].used)
            .unwrap_or(0);
        self.shapes[old] = shape;
        old
    }

    /// The thing is not found, but something new of about its size is close
    /// to where it was: it has another shape now.
    fn changed_shape(&mut self, now: &Picture, going: (f64, f64)) -> Option<(usize, i32, i32)> {
        let (i, x, y) = self.here?;
        let shape = &self.shapes[i];
        let was = (x as f64 + shape.middle.0, y as f64 + shape.middle.1);
        let speed = (going.0 - was.0).hypot(going.1 - was.1);
        let reach = (3 * shape.area.width().max(shape.area.height())) as f64 + 1.5 * speed;
        let near = Area {
            x0: (was.0 - reach) as i32,
            y0: (was.1 - reach) as i32,
            x1: (was.0 + reach) as i32,
            y1: (was.1 + reach) as i32,
        }
        .inside(now);
        let new = |x, y| {
            let i = y as usize * now.width + x as usize;
            differs(now.data[i], self.back.data[i])
        };
        let far = |s: &(Shape, (i32, i32))| {
            let m = s.0.area.middle();
            let (x, y) = (s.1.0 as f64 + m.0, s.1.1 as f64 + m.1);
            (x - going.0).hypot(y - going.1)
        };
        let groups = groups(near, new);
        // Not when all kinds of things move there, such as a video.
        let all: usize = groups.iter().map(|g| g.len()).sum();
        let (shape, (x, y)) = groups
            .iter()
            .take_while(|g| g.len() >= FEWEST && g.len() * 2 > all)
            .map(|g| place(g, now))
            .filter(|s| self.fits(s.0.area))
            .min_by(|a, b| far(a).total_cmp(&far(b)))?;
        Some((self.add(shape), x, y))
    }

    /// While the thing is lost: if all that moves in the picture is one thing
    /// of about its size, that must be it.
    fn only_mover(&mut self, now: &Picture, changed: &Blocks) -> Option<(usize, i32, i32)> {
        let area = changed.area(60)?.inside(now);
        // (While it is lost, `back` is simply the last picture.)
        let new = |x: i32, y: i32| {
            let i = y as usize * now.width + x as usize;
            differs(now.data[i], self.back.data[i])
        };
        let groups = groups(area, new);
        let big = groups.iter().filter(|g| g.len() >= FEWEST).count();
        if !(2..=4).contains(&big) {
            return None;
        }
        let (shape, _, spots) = moved(&self.back, now, area, Some(self))?;
        Some((self.add(shape), spots[0].0, spots[0].1))
    }

    /// Pixels around the shape that come along with it, belong to it.
    fn learn(&mut self, now: &Picture, i: usize, (x, y): (i32, i32)) {
        let moved = self.here.is_none_or(|h| h != (i, x, y));
        if !moved {
            return;
        }
        let shape = &mut self.shapes[i];
        let mut more = Vec::new();
        for (dx, dy) in shape.around() {
            let k = shape.index(dx, dy);
            let (Some(n), Some(b)) = (at(now, x + dx, y + dy), at(&self.back, x + dx, y + dy))
            else {
                continue;
            };
            if shape.mask[k] || !differs(n, b) {
                continue;
            }
            let (times, grey) = &mut shape.maybe[k];
            match *times {
                -1 => {}
                0 => (*times, *grey) = (1, n),
                _ if grey.abs_diff(n) > CHANGED => *times = -1,
                4.. => more.push((dx, dy, *grey)),
                _ => *times += 1,
            }
        }
        // A few now and then, not the whole surroundings at once.
        if !more.is_empty() {
            let mut points = shape.points.clone();
            points.extend(more);
            let grown = Shape::new(points, Some(shape.middle));
            if grown.area.width().max(grown.area.height()) <= BIGGEST {
                // What was seen so far still counts.
                let old = shape.clone();
                *shape = grown;
                for (dx, dy) in old.around() {
                    let k = shape.index(dx, dy);
                    shape.maybe[k] = old.maybe[old.index(dx, dy)];
                }
            }
        }
    }

    /// The thing was lost: perhaps it changed its shape at the same moment
    /// as what is under it. Once it moves on it can be cut out. Then it is
    /// time to go back to the picture where it was lost, and look again.
    /// Gives the middle of its box in that picture.
    pub fn look_back(&mut self, now: &Picture, last: (f64, f64)) -> Option<(f64, f64)> {
        if self.since > LOOK_BACK {
            return None;
        }
        let (lost, back) = self.lost.as_ref()?;
        let size = self.shapes[0].area;
        let reach = 4.0 * size.width().max(size.height()) as f64 + 40.0;
        let near = Area {
            x0: (last.0 - reach) as i32,
            y0: (last.1 - reach) as i32,
            x1: (last.0 + reach) as i32,
            y1: (last.1 + reach) as i32,
        }
        .inside(now);
        let (shape, from, _) = moved(lost, now, near, Some(self))?;
        let mut back = back.clone();
        reveal(&mut back, now, &shape, from);
        let i = self.add(shape);
        self.back = back;
        self.lost = None;
        self.since = 0;
        self.here = Some((i, from.0, from.1));
        let m = self.shapes[i].middle;
        Some((from.0 as f64 + m.0, from.1 as f64 + m.1))
    }
}

/// How much of an area stayed the same, up to 1; 0 when even that is not
/// quite the same.
fn still(before: &Picture, now: &Picture, area: Area) -> f32 {
    let (mut same, mut noise, mut all) = (0u32, 0u32, 0u32);
    for y in area.y0..area.y1 {
        for x in area.x0..area.x1 {
            if let (Some(a), Some(b)) = (at(before, x, y), at(now, x, y)) {
                let d = a.abs_diff(b);
                all += 1;
                if d <= CHANGED {
                    same += 1;
                    noise += d as u32;
                }
            }
        }
    }
    if noise > same * 5 {
        return 0.0;
    }
    same as f32 / all.max(1) as f32
}

/// Puts the background where the thing was into `back`.
fn reveal(back: &mut Picture, now: &Picture, shape: &Shape, from: (i32, i32)) {
    for (dx, dy) in shape.around() {
        let (x, y) = (from.0 + dx, from.1 + dy);
        if let Some(v) = at(now, x, y) {
            back.data[y as usize * now.width + x as usize] = v;
        }
    }
}

/// Cuts a group of pixels out of `p`: its shape, and where it is.
fn place(group: &[(i32, i32)], p: &Picture) -> (Shape, (i32, i32)) {
    let x = group.iter().map(|g| g.0).min().unwrap_or(0);
    let y = group.iter().map(|g| g.1).min().unwrap_or(0);
    (cut_out(group, p), (x, y))
}

/// How much a shape at a spot differs from what is right around it.
fn stands_out(shape: &Shape, p: &Picture, (x, y): (i32, i32)) -> f32 {
    let (mut sum, mut n) = (0u32, 0u32);
    for &(dx, dy, _) in &shape.points {
        for (ex, ey) in [(dx + 1, dy), (dx - 1, dy), (dx, dy + 1), (dx, dy - 1)] {
            if !shape.mask[shape.index(ex, ey)]
                && let (Some(a), Some(b)) = (at(p, x + dx, y + dy), at(p, x + ex, y + ey))
            {
                sum += a.abs_diff(b) as u32;
                n += 1;
            }
        }
    }
    sum as f32 / n.max(1) as f32
}

/// Something in `area` of the picture `before` that is at another place
/// `now`: its shape, where it was and where it can be, the best spot first
/// (there is at least one). `like`: it must be about as
/// big as that.
#[allow(clippy::type_complexity)]
fn moved(
    before: &Picture,
    now: &Picture,
    area: Area,
    like: Option<&Sprite>,
) -> Option<(Shape, (i32, i32), Vec<(i32, i32, f32)>)> {
    let differ = |x: i32, y: i32| {
        let i = y as usize * now.width + x as usize;
        differs(before.data[i], now.data[i])
    };
    let mut tries = groups(area, differ);
    tries.truncate(4);
    if like.is_none() {
        // One thing makes up most of the changes, perhaps in pieces.
        let all: Vec<_> = tries.iter().flatten().copied().collect();
        tries.retain(|g| g.len() * 2 > all.len());
        tries.push(all);
    }
    let changed = Blocks::new(now, before);
    let most = tries.first().map_or(0, |g| g.len());
    for group in tries {
        if group.len() < FEWEST.max(most / 4) {
            continue;
        }
        let (shape, from) = place(&group, before);
        // The patch of background that the thing is over now, also "moved"
        // (to where the thing was). But it doesn't stand out.
        if stands_out(&shape, before, from) <= stands_out(&shape, now, from) {
            continue;
        }
        let a = shape.area;
        if a.width() > BIGGEST || a.height() > BIGGEST || like.is_some_and(|l| !l.fits(a)) {
            continue;
        }
        let mut spots = search(&shape, now, before, &changed, Look::Changes)
            .into_iter()
            // Quite away from where it was, so that what was uncovered there
            // is only background.
            .filter(|s| (s.0 - from.0).abs() > a.width() || (s.1 - from.1).abs() > a.height())
            .filter(|s| s.2 >= 0.82)
            .collect::<Vec<_>>();
        if !spots.is_empty() {
            spots.sort_by(|a, b| b.2.total_cmp(&a.2));
            return Some((shape, from, spots));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 320;
    const H: usize = 200;
    /// An arrow: black edge, white inside.
    const ARROW: [&str; 12] = [
        "#.......", "##......", "#o#.....", "#oo#....", "#ooo#...", "#oooo#..", "#ooooo#.",
        "#oooooo#", "#oo#####", "#o#o#...", "##.#o#..", "#...##..",
    ];
    /// A text cursor.
    const BEAM: [&str; 12] = [
        "##.##", "..#..", "..#..", "..#..", "..#..", "..#..", "..#..", "..#..", "..#..", "..#..",
        "..#..", "##.##",
    ];

    /// A white page with lines of "text" on a grey desktop.
    fn page() -> Picture {
        let mut data = vec![90; W * H];
        for y in 20..H {
            for x in 60..260 {
                let text = y % 16 < 7 && (x * 7 + y / 16 * 31) % 13 < 5 && (x / 3 + y) % 3 > 0;
                data[y * W + x] = if text { 30 } else { 250 };
            }
        }
        Picture {
            width: W,
            height: H,
            data,
        }
    }

    fn with(shape: &[&str], x: i32, y: i32) -> Picture {
        let mut p = page();
        for (dy, row) in shape.iter().enumerate() {
            for (dx, c) in row.bytes().enumerate() {
                let (x, y) = (x + dx as i32, y + dy as i32);
                if c != b'.' && at(&p, x, y).is_some() {
                    p.data[y as usize * W + x as usize] = if c == b'#' { 0 } else { 255 };
                }
            }
        }
        p
    }

    /// A box around a pointer at (x, y).
    fn around(x: i32, y: i32) -> Area {
        Area {
            x0: x - 6,
            y0: y - 6,
            x1: x + 14,
            y1: y + 18,
        }
    }

    #[test]
    fn a_pointer_is_cut_out_and_found_again() {
        let start = with(&ARROW, 100, 60);
        assert!(Sprite::left(&start, &start, around(100, 60)).is_none());
        let mut s = Sprite::left(&start, &with(&ARROW, 180, 90), around(100, 60)).unwrap();
        for (x, y) in [
            (100, 60),
            (110, 64),
            (150, 75),
            (240, 100),
            (270, 110),
            (20, 40),
        ] {
            let found = s.find(&with(&ARROW, x, y), (x as f64, y as f64));
            assert_eq!(found, Some((x as f64 + 4.0, y as f64 + 6.0)), "{x} {y}");
        }
        // Nothing there.
        assert_eq!(s.find(&page(), (20.0, 40.0)), None);
    }

    #[test]
    fn a_pointer_may_change_its_shape() {
        let start = with(&ARROW, 20, 60);
        let mut s = Sprite::left(&start, &with(&ARROW, 100, 60), around(20, 60)).unwrap();
        let mut going = (24.0, 66.0);
        for (shape, x) in [
            (&ARROW, 20),
            (&ARROW, 40),
            (&BEAM, 62),
            (&BEAM, 90),
            (&ARROW, 40),
        ] {
            let found = s.find(&with(shape, x, 60), going);
            let found = found.unwrap_or_else(|| panic!("{x}"));
            assert!((found.0 - x as f64 - 3.5).abs() < 3.0, "{x} {found:?}");
            assert!((found.1 - 66.0).abs() < 3.0, "{x} {found:?}");
            going = found;
        }
    }

    /// The pointer is a text cursor by the time it left the box.
    #[test]
    fn a_pointer_that_changed_while_it_left_is_noticed() {
        let start = with(&ARROW, 20, 60);
        let now = with(&BEAM, 120, 60);
        assert!(Sprite::left(&start, &now, around(20, 60)).is_none());
        assert!(Sprite::gone(&start, &now, around(20, 60)).is_some());
        assert!(Sprite::gone(&start, &start, around(20, 60)).is_none());
    }

    #[test]
    fn a_page_that_scrolls_is_not_a_pointer() {
        let start = page();
        let mut now = page();
        for y in 20..H - 10 {
            for x in 60..260 {
                now.data[y * W + x] = start.data[(y + 10) * W + x];
            }
        }
        for x in (70..200).step_by(9) {
            let area = around(x, 80);
            assert!(Sprite::left(&start, &now, area).is_none(), "{x}");
            assert!(Sprite::gone(&start, &now, area).is_none(), "{x}");
        }
    }
}
