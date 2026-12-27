//! Follows something through a video, for cover boxes that move by
//! themselves. Plain Rust, no GStreamer: it is given one grey picture after
//! another and says where the thing is in each.
//!
//! It remembers what was in the box you drew, and looks for the spot that
//! looks most like it in every picture: first roughly, on a small copy of the
//! picture, then exactly at the best few spots. How alike two spots are is
//! counted from -1 to 1 and doesn't change when the picture gets lighter or
//! darker.

use crate::model::{BoxKey, Ns, Rect, SECOND};
use crate::sprite::{Area, Sprite};

/// Alike enough, close to where the thing was going.
const NEAR_ENOUGH: f32 = 0.6;
/// Alike enough anywhere in the picture, after a jump or when it comes back.
const FAR_ENOUGH: f32 = 0.85;
/// So alike that there is no need to look at the rest of the picture.
const SURE: f32 = 0.85;
/// Something that looks this much less like it from one picture to the next
/// may be something else.
const SUDDEN: f32 = 0.05;
/// The part of the thing that must be in the picture to recognise it.
const MIN_SEEN: f32 = 0.3;
/// The best rough spots to look at closely.
const SPOTS: usize = 10;
/// The best of those, to look at exactly.
const CLOSE_SPOTS: usize = 3;
/// How many points of the thing are compared: closely, and roughly.
const FINE_POINTS: f64 = 2000.0;
const ROUGH_POINTS: f64 = 300.0;
/// A thing this plain (in grey levels, out of 255) can't be recognised.
const MIN_DETAIL: f32 = 3.0;
/// When the thing has been gone this long, not every picture is searched,
/// but one in `NOW_AND_THEN`: searching everywhere is slow.
const LONG_GONE: Ns = 2 * SECOND;
const NOW_AND_THEN: usize = 4;
/// Being out of sight for less than this is not worth a mention.
const SHORT: Ns = SECOND / 2;
/// How long a thing that slid out at the edge may take to be all gone.
const SLIDE_OUT: Ns = SECOND;
/// Coming back in at the edge, a thing is recognised a little late: it gets
/// covered this much earlier.
const COMES_IN: Ns = SECOND / 2;
/// A box's point is put this much before its frame, so that rounding can't
/// make it one frame late.
const EARLY: Ns = 10_000;

/// A grey picture, a byte for each pixel.
#[derive(Clone)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

impl Picture {
    /// A copy `by` times smaller (each pixel the average of a block).
    fn smaller(&self, by: usize) -> Small {
        let (w, h) = ((self.width / by).max(1), (self.height / by).max(1));
        let mut data = Vec::with_capacity(w * h);
        let mut sums = vec![0u32; w];
        let share = 1.0 / (by * by) as f32;
        for y in 0..h {
            sums.fill(0);
            for row in 0..by {
                let start = (y * by + row).min(self.height - 1) * self.width;
                let line = &self.data[start..start + self.width];
                for (sum, block) in sums.iter_mut().zip(line.chunks(by)) {
                    *sum += block.iter().map(|&v| v as u32).sum::<u32>();
                }
            }
            data.extend(sums.iter().map(|&s| s as f32 * share - 128.0));
        }
        Small { w, h, data }
    }
}

struct Small {
    w: usize,
    h: usize,
    data: Vec<f32>,
}

/// Adds up how alike two lists of values are, point by point.
#[derive(Default)]
struct Alike {
    n: f32,
    a: f32,
    b: f32,
    aa: f32,
    bb: f32,
    ab: f32,
}

impl Alike {
    #[inline]
    fn add(&mut self, a: f32, b: f32, weight: f32) {
        self.n += weight;
        self.a += weight * a;
        self.b += weight * b;
        self.aa += weight * a * a;
        self.bb += weight * b * b;
        self.ab += weight * a * b;
    }

    /// Adds a whole row, 8 values at a time (which is several times faster).
    #[inline]
    fn add_row(&mut self, a: &[f32], b: &[f32]) {
        const N: usize = 8;
        let mut sums = [[0f32; N]; 5];
        let (rows_a, rest_a) = a.as_chunks::<N>();
        let (rows_b, rest_b) = b.as_chunks::<N>();
        for (a, b) in rows_a.iter().zip(rows_b) {
            for i in 0..N {
                sums[0][i] += a[i];
                sums[1][i] += b[i];
                sums[2][i] += a[i] * a[i];
                sums[3][i] += b[i] * b[i];
                sums[4][i] += a[i] * b[i];
            }
        }
        let total = sums.map(|s| s.iter().sum::<f32>());
        self.n += (rows_a.len() * N) as f32;
        self.a += total[0];
        self.b += total[1];
        self.aa += total[2];
        self.bb += total[3];
        self.ab += total[4];
        for (&a, &b) in rest_a.iter().zip(rest_b) {
            self.add(a, b, 1.0);
        }
    }

    fn score(&self) -> f32 {
        if self.n <= 0.0 {
            return -1.0;
        }
        let (ma, mb) = (self.a / self.n, self.b / self.n);
        let va = self.aa / self.n - ma * ma;
        let vb = self.bb / self.n - mb * mb;
        if va < 1.0 || vb < 1.0 {
            return -1.0; // a plain spot is like nothing
        }
        (self.ab / self.n - ma * mb) / (va * vb).sqrt()
    }
}

/// What the thing looks like: `nx` x `ny` points spread over the box.
#[derive(Clone)]
struct Look {
    nx: usize,
    ny: usize,
    points: Vec<f32>,
}

impl Look {
    /// The same with fewer points.
    fn rougher(&self, nx: usize, ny: usize) -> Look {
        let (nx, ny) = (nx.clamp(1, self.nx), ny.clamp(1, self.ny));
        let part = |i: usize, n: usize, of: usize| {
            let a = i * of / n;
            a..((i + 1) * of / n).max(a + 1)
        };
        let mut points = Vec::with_capacity(nx * ny);
        for y in 0..ny {
            for x in 0..nx {
                let (rows, columns) = (part(y, ny, self.ny), part(x, nx, self.nx));
                let n = (rows.len() * columns.len()) as f32;
                let sum: f32 = rows
                    .flat_map(|r| columns.clone().map(move |c| (r, c)))
                    .map(|(r, c)| self.points[r * self.nx + c])
                    .sum();
                points.push(sum / n);
            }
        }
        Look { nx, ny, points }
    }

    /// How much the points differ from each other.
    fn detail(&self) -> f32 {
        let n = self.points.len().max(1) as f32;
        let mean = self.points.iter().sum::<f32>() / n;
        (self.points.iter().map(|p| (p - mean).powi(2)).sum::<f32>() / n).sqrt()
    }
}

/// A place in the picture, in pixels of the picture as given. It can stick
/// out at the edges.
#[derive(Clone, Copy, Debug)]
struct Place {
    /// The middle.
    x: f64,
    y: f64,
    /// Size, compared with the box as drawn.
    scale: f64,
}

/// What to check, because the thing was not found everywhere.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Lost {
    /// It went out of the picture at this moment and did not come back.
    Left(Ns),
    /// It could not be recognised any more from this moment.
    Gone(Ns),
    /// It could not be recognised between these moments.
    Between(Ns, Ns),
}

/// Where the thing is in one frame. None: not in the picture.
type Seen = (Ns, Option<Rect>);

/// Where the thing went when it could not be found.
#[derive(Clone, Copy, PartialEq)]
enum State {
    Found,
    /// Sliding out at the edge since this moment.
    SlidingOut(Ns),
    /// Out of the picture since this moment.
    Out(Ns),
    /// Lost in the middle of the picture since this moment.
    Missing(Ns),
}

pub struct Tracker {
    width: f64,
    height: f64,
    /// Size of the box as drawn, in pixels.
    size: (f64, f64),
    /// How many times smaller the copies are to look closely and roughly.
    fine: usize,
    rough: usize,
    /// How much each point counts: the middle of the box more than its
    /// edges, where the background shows.
    weights: Vec<f32>,
    all_weights: f32,
    /// What was in the box as drawn, and what the thing looks like lately.
    first: Look,
    recent: Look,
    place: Place,
    speed: (f64, f64),
    state: State,
    /// How alike it was in the last picture without doubt.
    alike: f32,
    /// How many pictures ago it suddenly looked less like it. Until it looks
    /// right again, this may be a lookalike, such as the next name in a list.
    doubt: Option<u32>,
    /// The first time it was lost in the middle of the picture, and back.
    missed: Option<(Ns, Ns)>,
    /// Pictures not searched since the last one that was.
    skipped: usize,
    /// The first picture, and the box in it.
    start: Picture,
    drawn: Place,
    /// A small thing on a background that doesn't move along, such as a mouse
    /// pointer, is followed by its own pixels only.
    sprite: Option<Sprite>,
    /// How often in a row it looked as if such a thing had left the box.
    gone: usize,
    /// The last moment it was lost for which the pictures were looked at once
    /// more, with what became known later.
    again: Option<Ns>,
    seen: Vec<Seen>,
}

impl Tracker {
    /// Starts with the thing in `rect` (fractions of the picture) at `t`.
    pub fn new(picture: &Picture, rect: Rect, t: Ns) -> Result<Tracker, String> {
        let (width, height) = (picture.width as f64, picture.height as f64);
        let size = ((rect.w * width).max(4.0), (rect.h * height).max(4.0));
        let area = size.0 * size.1;
        let thin = size.0.min(size.1);
        let fine = ((area / FINE_POINTS).sqrt() as usize).clamp(1, (thin / 6.0).max(1.0) as usize);
        let rough = ((area / ROUGH_POINTS).sqrt().ceil() as usize)
            .min((thin / 3.0) as usize)
            .max(fine);
        let along = |v: f64| ((v / fine as f64).round() as usize).max(2);
        let (nx, ny) = (along(size.0), along(size.1));
        let hill = |i: usize, n: usize| {
            let v = (2 * i + 1) as f32 / n as f32 - 1.0;
            1.0 - v * v
        };
        let weights: Vec<f32> = (0..ny)
            .flat_map(|y| (0..nx).map(move |x| 0.3 + 0.7 * hill(x, nx) * hill(y, ny)))
            .collect();
        let blank = Look {
            nx,
            ny,
            points: Vec::new(),
        };
        let mut tracker = Tracker {
            width,
            height,
            size,
            fine,
            rough,
            all_weights: weights.iter().sum(),
            weights,
            first: blank.clone(),
            recent: blank,
            place: Place {
                x: (rect.x + rect.w / 2.0) * width,
                y: (rect.y + rect.h / 2.0) * height,
                scale: 1.0,
            },
            speed: (0.0, 0.0),
            state: State::Found,
            alike: 1.0,
            doubt: None,
            missed: None,
            skipped: 0,
            start: picture.clone(),
            drawn: Place {
                x: 0.0,
                y: 0.0,
                scale: 1.0,
            },
            sprite: None,
            gone: 0,
            again: None,
            seen: vec![(t, Some(rect))],
        };
        tracker.first = tracker.look(&picture.smaller(fine), tracker.place);
        tracker.recent = tracker.first.clone();
        tracker.drawn = tracker.place;
        if tracker.first.detail() < MIN_DETAIL {
            return Err(
                "That spot is too plain to follow. Draw the box so that it has some detail in \
                 it, such as an edge or some text."
                    .into(),
            );
        }
        Ok(tracker)
    }

    /// Where the points of the box at `p` are in a copy `by` times smaller:
    /// the first one, and how far apart they are.
    fn spread(&self, p: Place, by: usize) -> ((f64, f64), (f64, f64)) {
        let by = by as f64;
        let (w, h) = (self.size.0 * p.scale / by, self.size.1 * p.scale / by);
        let step = (w / self.first.nx as f64, h / self.first.ny as f64);
        let first = (
            p.x / by - w / 2.0 + step.0 / 2.0 - 0.5,
            p.y / by - h / 2.0 + step.1 / 2.0 - 0.5,
        );
        (first, step)
    }

    /// Goes through the points of the box at `p` that are in the picture, or
    /// only `every` second or third one each way: (which one, its value).
    #[inline]
    fn each_point(&self, small: &Small, p: Place, every: usize, mut f: impl FnMut(usize, f32)) {
        let ((x0, y0), (dx, dy)) = self.spread(p, self.fine);
        let nx = self.first.nx;
        let (last_x, last_y) = ((small.w - 1) as f64, (small.h - 1) as f64);
        for j in (0..self.first.ny).step_by(every) {
            let y = y0 + j as f64 * dy;
            if y < -0.5 || y > last_y + 0.5 {
                continue;
            }
            let y = y.clamp(0.0, last_y);
            let row = y as usize;
            let below = (row + 1).min(small.h - 1);
            let fy = (y - row as f64) as f32;
            let above = &small.data[row * small.w..][..small.w];
            let below = &small.data[below * small.w..][..small.w];
            for i in (0..nx).step_by(every) {
                let x = x0 + i as f64 * dx;
                if x < -0.5 || x > last_x + 0.5 {
                    continue;
                }
                let x = x.clamp(0.0, last_x);
                let left = x as usize;
                let right = (left + 1).min(small.w - 1);
                let fx = (x - left as f64) as f32;
                let a = above[left] + (above[right] - above[left]) * fx;
                let b = below[left] + (below[right] - below[left]) * fx;
                f(j * nx + i, a + (b - a) * fy);
            }
        }
    }

    /// What is in the box at `p` now. (Points outside the picture are 0.)
    fn look(&self, small: &Small, p: Place) -> Look {
        let mut points = vec![0.0; self.first.nx * self.first.ny];
        self.each_point(small, p, 1, |i, v| points[i] = v);
        Look {
            points,
            ..self.first
        }
    }

    /// How much the place `p` looks like `look`. Being partly outside the
    /// picture costs a little.
    fn alike(&self, small: &Small, look: &Look, p: Place) -> f32 {
        self.about_alike(small, look, p, 1)
    }

    /// The same, comparing only `every` second or third point each way.
    fn about_alike(&self, small: &Small, look: &Look, p: Place, every: usize) -> f32 {
        let mut sum = Alike::default();
        self.each_point(small, p, every, |i, v| {
            sum.add(look.points[i], v, self.weights[i]);
        });
        let seen = sum.n * (every * every) as f32 / self.all_weights;
        if seen < MIN_SEEN {
            return -1.0;
        }
        sum.score() - 0.15 * (1.0 - seen)
    }

    /// Moves `p` step by step to where it looks most like `look`: to a part
    /// of a pixel, or just to about the right place if `quick`.
    fn settle(&self, small: &Small, look: &Look, p: Place, quick: bool) -> (Place, f32) {
        // Leaves out points, if there are plenty.
        let every = match look.points.len() {
            0..600 => 1,
            _ if !quick => 1,
            600..1400 => 2,
            _ => 3,
        };
        let every = every.min((look.ny.min(look.nx) / 5).max(1));
        let score = |p| self.about_alike(small, look, p, every);
        let mut best = (p, score(p));
        let mut step = (self.rough as f64 / 2.0).max(self.fine as f64);
        let (smallest, tries) = if quick { (1.0, 2) } else { (0.2, 8) };
        while step >= self.fine as f64 * smallest {
            for _ in 0..tries {
                let from = best.0;
                for (dx, dy) in [
                    (-1.0, 0.0),
                    (1.0, 0.0),
                    (0.0, -1.0),
                    (0.0, 1.0),
                    (-1.0, -1.0),
                    (1.0, -1.0),
                    (-1.0, 1.0),
                    (1.0, 1.0),
                ] {
                    let p = Place {
                        x: from.x + dx * step,
                        y: from.y + dy * step,
                        ..from
                    };
                    let now = score(p);
                    if now > best.1 {
                        best = (p, now);
                    }
                }
                if best.0.x == from.x && best.0.y == from.y {
                    break;
                }
            }
            step /= 2.0;
        }
        best
    }

    /// The best spots for `look` in the rough copy, no further than `reach`
    /// pixels from `around`.
    fn spots(&self, small: &Small, look: &Look, around: Place, reach: f64) -> Vec<Place> {
        let by = self.rough as f64;
        let (w, h) = (
            self.size.0 * around.scale / by,
            self.size.1 * around.scale / by,
        );
        let look = look.rougher((w.round() as usize).max(2), (h.round() as usize).max(2));
        let (nx, ny) = (look.nx as i64, look.ny as i64);
        // Top left corners to try, in pixels of the rough copy.
        let range = |middle: f64, n: i64, full: usize| {
            let out = (n as f64 * (1.0 - MIN_SEEN as f64)) as i64;
            let at = (middle / by - n as f64 / 2.0).round() as i64;
            let reach = (reach / by).ceil() as i64;
            let first = (at - reach).max(-out);
            (first, (at + reach).min(full as i64 - n + out))
        };
        let (x0, x1) = range(around.x, nx, small.w);
        let (y0, y1) = range(around.y, ny, small.h);
        if x1 < x0 || y1 < y0 {
            return Vec::new();
        }
        let mut all = Vec::with_capacity(((x1 - x0 + 1) * (y1 - y0 + 1)) as usize);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let (from, to) = ((-x).max(0), (small.w as i64 - x).min(nx));
                let mut sum = Alike::default();
                for j in (-y).max(0)..(small.h as i64 - y).min(ny) {
                    let a = &look.points[(j * nx + from) as usize..(j * nx + to) as usize];
                    let at = (y + j) * small.w as i64 + x;
                    let b = &small.data[(at + from) as usize..(at + to) as usize];
                    sum.add_row(a, b);
                }
                all.push((sum.score(), x, y));
            }
        }
        all.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
        let mut best: Vec<(i64, i64)> = Vec::new();
        for (score, x, y) in all {
            if score < 0.2 || best.len() == SPOTS {
                break;
            }
            // Not right next to one that is already there.
            let next_to = |&(bx, by): &(i64, i64)| {
                (bx - x).abs() <= (nx / 3).max(1) && (by - y).abs() <= (ny / 3).max(1)
            };
            if !best.iter().any(next_to) {
                best.push((x, y));
            }
        }
        best.into_iter()
            .map(|(x, y)| Place {
                x: (x as f64 + nx as f64 / 2.0) * by,
                y: (y as f64 + ny as f64 / 2.0) * by,
                scale: around.scale,
            })
            .collect()
    }

    /// Looks closely at `spots`: the best place, how alike it is, and how
    /// alike it is with a bit taken off for being far from `around`.
    fn closest(&self, small: &Small, spots: Vec<Place>, around: Place) -> Option<(Place, f32)> {
        let far = |p: Place| {
            let d = (p.x - around.x).hypot(p.y - around.y) / self.width;
            0.1 * d.min(1.0) as f32
        };
        let mut spots: Vec<_> = spots
            .into_iter()
            .map(|p| self.settle(small, &self.recent, p, true))
            .collect();
        spots.sort_by(|a, b| (b.1 - far(b.0)).total_cmp(&(a.1 - far(a.0))));
        spots
            .into_iter()
            .take(CLOSE_SPOTS)
            .map(|(p, _)| {
                let lately = self.settle(small, &self.recent, p, false);
                // The first look holds the box in place exactly; the recent
                // one alone would let it creep off, a bit at a time.
                let first = self.settle(small, &self.first, lately.0, false);
                if first.1 >= 0.75 || first.1 >= lately.1 {
                    (first.0, first.1.max(lately.1))
                } else {
                    lately
                }
            })
            .max_by(|a, b| (a.1 - far(a.0)).total_cmp(&(b.1 - far(b.0))))
    }

    /// Whether the thing got a bit bigger or smaller.
    fn resized(&self, small: &Small, found: (Place, f32)) -> Place {
        let score = |look: &Look, p| self.alike(small, look, p);
        // Judged by the look that fits best now.
        let look = if score(&self.first, found.0) >= 0.75 {
            &self.first
        } else {
            &self.recent
        };
        let mut best = (found.0, score(look, found.0));
        for factor in [0.96, 0.98, 1.02, 1.04] {
            let p = Place {
                scale: (found.0.scale * factor).clamp(0.2, 5.0),
                ..found.0
            };
            let tried = self.settle(small, look, p, false);
            if tried.1 > best.1 + 0.004 {
                best = tried;
            }
        }
        best.0
    }

    /// The box at `p`, cut off at the edges of the picture; None when it is
    /// all outside.
    fn rect(&self, p: Place) -> Option<Rect> {
        let (w, h) = (self.size.0 * p.scale / 2.0, self.size.1 * p.scale / 2.0);
        // A pointer that turned into something bigger is covered as well.
        let [left, top, right, bottom] = self
            .sprite
            .as_ref()
            .and_then(|s| s.reach())
            .map_or([0.0; 4], |r| r.map(|r| r + 2.0));
        let cut = |middle: f64, before: f64, after: f64, full: f64| {
            let a = (middle - before).max(0.0);
            let b = (middle + after).min(full);
            (b - a >= 1.0).then_some((a / full, (b - a) / full))
        };
        let (x, w) = cut(p.x, w.max(left), w.max(right), self.width)?;
        let (y, h) = cut(p.y, h.max(top), h.max(bottom), self.height)?;
        Some(Rect { x, y, w, h })
    }

    fn sticks_out(&self, p: Place) -> bool {
        let (w, h) = (
            self.size.0 * p.scale / 2.0 - 1.0,
            self.size.1 * p.scale / 2.0 - 1.0,
        );
        p.x < w || p.y < h || p.x > self.width - w || p.y > self.height - h
    }

    /// Finds the thing in the next picture. When it only now becomes clear
    /// what the thing is, gives the moment to go back to: the next picture
    /// must then be the one of that moment.
    pub fn next(&mut self, picture: &Picture, t: Ns) -> Option<Ns> {
        if let State::Out(since) | State::Missing(since) = self.state
            && t - since > LONG_GONE
            && self.skipped + 1 < NOW_AND_THEN
        {
            self.skipped += 1;
            self.not_found(self.place, t);
            return None;
        }
        if self.sprite.is_some() {
            return self.next_sprite(picture, t);
        }
        // Often in the beginning: a pointer that leaves a button also changes
        // the button, so there is only a moment to tell. Later not every
        // time, because it takes a while.
        let often = self.seen.len() < 60 || self.seen.len().is_multiple_of(3);
        if often && self.cut_out(picture) {
            let from = self.seen[0].0;
            self.seen.clear();
            return Some(from);
        }
        let fine = picture.smaller(self.fine);
        let rough = picture.smaller(self.rough);
        let going = Place {
            x: self.place.x + self.speed.0,
            y: self.place.y + self.speed.1,
            ..self.place
        };
        let mut found = None;
        if self.state == State::Found {
            let size = self.size.0.max(self.size.1) * self.place.scale;
            let reach = (0.12 * self.width)
                .max(0.75 * size)
                .max(self.speed.0.hypot(self.speed.1));
            let mut spots = self.spots(&rough, &self.recent, going, reach);
            spots.extend([going, self.place]);
            found = self
                .closest(&fine, spots, going)
                .filter(|f| f.1 >= NEAR_ENOUGH);
        }
        let suddenly = found.is_some_and(|f| f.1 < self.alike - SUDDEN);
        let check = suddenly && self.doubt.is_none_or(|n| n % 3 == 0);
        if check || found.is_none_or(|f| f.1 < SURE) {
            // Perhaps it jumped, or it is back: look everywhere.
            let everywhere = 2.0 * (self.width + self.height);
            let mut spots = self.spots(&rough, &self.recent, going, everywhere);
            if self.recent.points != self.first.points {
                spots.extend(self.spots(&rough, &self.first, going, everywhere));
            }
            let far = self
                .closest(&fine, spots, going)
                .filter(|f| f.1 >= FAR_ENOUGH);
            if far.is_some_and(|far| found.is_none_or(|near| far.1 > near.1 + 0.03)) {
                found = far;
            }
        }
        let skipped = std::mem::take(&mut self.skipped);
        match found {
            Some(found) => self.found(&fine, found, skipped, t),
            None => self.not_found(going, t),
        }
        None
    }

    /// Whether a small thing has left the box as drawn, while its background
    /// stayed. Then everything starts again, with that thing.
    fn cut_out(&mut self, picture: &Picture) -> bool {
        // In a big box that would be just any part of what is in it.
        if self.size.0.max(self.size.1) > 0.17 * self.width {
            return false;
        }
        let (w, h) = (self.size.0 / 2.0, self.size.1 / 2.0);
        let drawn = Area {
            x0: (self.drawn.x - w).round() as i32,
            y0: (self.drawn.y - h).round() as i32,
            x1: (self.drawn.x + w).round() as i32,
            y1: (self.drawn.y + h).round() as i32,
        };
        self.sprite = Sprite::left(&self.start, picture, drawn);
        if self.sprite.is_none() {
            // It may look different where it went, so it isn't found there.
            // (Not when it is simply being followed.)
            let away = (self.place.x - self.drawn.x).hypot(self.place.y - self.drawn.y);
            let followed = self.state == State::Found && away > w.min(h) / 2.0;
            let gone = Sprite::gone(&self.start, picture, drawn).filter(|_| !followed);
            self.gone = if gone.is_some() { self.gone + 1 } else { 0 };
            if self.gone >= 3 {
                self.sprite = gone;
            }
        }
        if self.sprite.is_none() {
            return false;
        }
        self.place = self.drawn;
        self.speed = (0.0, 0.0);
        self.state = State::Found;
        self.missed = None;
        self.skipped = 0;
        true
    }

    /// A pointer that wasn't recognized for a moment went on meanwhile, most
    /// likely in a straight line.
    fn fill_gap(&mut self, to: Place, t: Ns) {
        let (State::Missing(since), from) = (self.state, self.place) else {
            return;
        };
        if t - since > SECOND / 4 {
            return;
        }
        let gap = self.seen.partition_point(|s| s.0 < since);
        let steps = (self.seen.len() - gap + 1) as f64;
        for i in gap..self.seen.len() {
            let part = (i - gap + 1) as f64 / steps;
            self.seen[i].1 = self.rect(Place {
                x: from.x + (to.x - from.x) * part,
                y: from.y + (to.y - from.y) * part,
                scale: 1.0,
            });
        }
    }

    fn next_sprite(&mut self, picture: &Picture, t: Ns) -> Option<Ns> {
        let sprite = self.sprite.as_mut()?;
        let going = Place {
            x: self.place.x + self.speed.0,
            y: self.place.y + self.speed.1,
            scale: 1.0,
        };
        let skipped = std::mem::take(&mut self.skipped);
        if let Some((x, y)) = sprite.find(picture, (going.x, going.y)) {
            if let State::Missing(since) | State::SlidingOut(since) = self.state
                && self.again.is_none_or(|a| a < since)
                && sprite.look_again()
            {
                self.again = Some(since);
                self.seen.retain(|s| s.0 < since);
                return Some(since);
            }
            let place = Place { x, y, scale: 1.0 };
            self.fill_gap(place, t);
            self.found_at(place, skipped, t);
            return None;
        }
        let last = (self.place.x, self.place.y);
        if let State::Missing(since) | State::SlidingOut(since) = self.state
            && let Some((x, y)) = sprite.look_back(picture, last)
        {
            self.seen.retain(|s| s.0 < since);
            self.place = Place { x, y, scale: 1.0 };
            self.speed = (0.0, 0.0);
            self.state = State::Found;
            return Some(since);
        }
        self.not_found(going, t);
        None
    }

    fn found(&mut self, fine: &Small, found: (Place, f32), skipped: usize, t: Ns) {
        let place = self.resized(fine, found);
        if found.1 < self.alike - SUDDEN {
            self.doubt = Some(self.doubt.map_or(0, |n| n + 1));
        } else {
            self.doubt = None;
            self.alike = found.1;
        }
        self.found_at(place, skipped, t);
        // Keep up with how it looks, but only while it is clearly seen.
        let same = self.alike(fine, &self.recent, place);
        if self.doubt.is_none() && (0.7..0.92).contains(&same) && !self.sticks_out(place) {
            self.recent = self.look(fine, place);
        }
    }

    fn found_at(&mut self, place: Place, skipped: usize, t: Ns) {
        let out = self.sticks_out(place);
        // It may have been back already in the pictures that were skipped.
        let mut earlier = skipped;
        if let State::Out(since) = self.state
            && out
        {
            // It came in at the edge: cover that part a bit earlier too.
            let from = since.max(t.saturating_sub(COMES_IN));
            let late = self.seen.iter().rev().take_while(|s| s.0 >= from);
            earlier = earlier.max(late.count());
        }
        let rect = self.rect(place);
        for s in self.seen.iter_mut().rev().take(earlier) {
            s.1 = rect;
        }
        if let State::Missing(since) = self.state
            && t - since > SHORT
        {
            self.missed = self.missed.or(Some((since, t)));
        }
        self.speed = if self.state == State::Found {
            (place.x - self.place.x, place.y - self.place.y)
        } else {
            (0.0, 0.0)
        };
        self.place = place;
        self.state = State::Found;
        self.seen.push((t, rect));
    }

    fn not_found(&mut self, going: Place, t: Ns) {
        if self.state == State::Found {
            self.state = if self.sticks_out(going) {
                State::SlidingOut(t)
            } else {
                State::Missing(t)
            };
        }
        if let State::SlidingOut(since) = self.state {
            // Keep the box going until the last bit is out.
            self.place = going;
            if self.rect(going).is_none() {
                self.state = State::Out(t);
            } else if t - since > SLIDE_OUT {
                self.state = State::Missing(since);
            }
        }
        let gone = matches!(self.state, State::Out(_));
        self.seen.push((t, self.rect(self.place).filter(|_| !gone)));
    }

    /// Where to check first, if the thing was not found everywhere.
    pub fn lost(&self) -> Option<Lost> {
        if let Some((from, to)) = self.missed {
            return Some(Lost::Between(from, to));
        }
        match self.state {
            State::Found => None,
            State::SlidingOut(t) | State::Out(t) => Some(Lost::Left(t)),
            State::Missing(t) => Some(Lost::Gone(t)),
        }
    }

    /// The points of a cover box that follows the thing.
    pub fn keys(&self) -> Vec<BoxKey> {
        // Off by less than this doesn't show.
        keys(&self.seen, 0.6 / self.width, 0.6 / self.height)
    }
}

/// The fewest points with which a box glides past all of `seen`, not further
/// off than `dx` and `dy`.
fn keys(seen: &[Seen], dx: f64, dy: f64) -> Vec<BoxKey> {
    // Frames that one glide may span.
    const LONGEST: usize = 300;
    // While the thing is out of the picture, the (hidden) box waits where it
    // was last.
    let mut last = seen.iter().find_map(|s| s.1);
    let frames: Vec<BoxKey> = seen
        .iter()
        .filter_map(|&(t, rect)| {
            last = rect.or(last);
            let r = last?;
            Some(BoxKey {
                t: t.saturating_sub(EARLY),
                x: r.x,
                y: r.y,
                w: r.w,
                h: r.h,
                visible: rect.is_some(),
            })
        })
        .collect();
    let glides = |a: usize, b: usize| {
        let (p, q) = (&frames[a], &frames[b]);
        frames[a..=b].iter().all(|k| {
            let f = (k.t - p.t) as f64 / (q.t - p.t).max(1) as f64;
            let off = |p: f64, q: f64, k: f64| (p + (q - p) * f - k).abs();
            k.visible == p.visible
                && off(p.x, q.x, k.x) <= dx
                && off(p.x + p.w, q.x + q.w, k.x + k.w) <= dx
                && off(p.y, q.y, k.y) <= dy
                && off(p.y + p.h, q.y + q.h, k.y + k.h) <= dy
        })
    };
    let mut out = Vec::new();
    let mut at = 0;
    while at < frames.len() {
        out.push(frames[at]);
        let mut to = at + 1;
        while to + 1 < frames.len() && to + 1 - at <= LONGEST && glides(at, to + 1) {
            to += 1;
        }
        at = to;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 640;
    const H: usize = 360;
    const FRAME: Ns = SECOND / 30;

    /// Something with detail, different for each `kind`: 0 to 255.
    fn pattern(kind: u32, x: i64, y: i64) -> u8 {
        let mut v = (x / 5) as u32 ^ ((y / 5) as u32).wrapping_mul(97) ^ kind.wrapping_mul(7919);
        v = v.wrapping_mul(0x9E37_79B1);
        v ^= v >> 15;
        v = v.wrapping_mul(0x85EB_CA77);
        (v >> 24) as u8
    }

    /// A picture with soft shapes as its background, and things on it:
    /// (kind, middle, size).
    fn picture(things: &[(u32, f64, f64, f64, f64)]) -> Picture {
        let mut data = Vec::with_capacity(W * H);
        for y in 0..H {
            for x in 0..W {
                let (fx, fy) = (x as f64, y as f64);
                let mut v = 120.0 + 50.0 * (fx / 37.0).sin() * (fy / 23.0).cos();
                for &(kind, cx, cy, w, h) in things {
                    let (u, w2) = (fx - cx + w / 2.0, fy - cy + h / 2.0);
                    if u >= 0.0 && w2 >= 0.0 && u < w && w2 < h {
                        // Always 60 x 40 squares of detail, however big.
                        let at = |v: f64, full: f64, n: f64| (v / full * n) as i64;
                        v = pattern(kind, at(u, w, 60.0), at(w2, h, 40.0)) as f64;
                    }
                }
                data.push(v as u8);
            }
        }
        Picture {
            width: W,
            height: H,
            data,
        }
    }

    fn rect(cx: f64, cy: f64, w: f64, h: f64) -> Rect {
        Rect {
            x: (cx - w / 2.0) / W as f64,
            y: (cy - h / 2.0) / H as f64,
            w: w / W as f64,
            h: h / H as f64,
        }
    }

    /// Middle and width of a box, in pixels.
    fn middle(r: Rect) -> (f64, f64, f64) {
        let (w, h) = (W as f64, H as f64);
        ((r.x + r.w / 2.0) * w, (r.y + r.h / 2.0) * h, r.w * w)
    }

    /// Follows a 60 x 40 thing along `path` and checks every frame.
    fn check(path: &[(f64, f64)], others: &[(u32, f64, f64, f64, f64)]) {
        let show = |(x, y): (f64, f64)| {
            let mut all = others.to_vec();
            all.push((1, x, y, 60.0, 40.0));
            picture(&all)
        };
        let start = rect(path[0].0, path[0].1, 60.0, 40.0);
        let mut t = Tracker::new(&show(path[0]), start, 0).unwrap();
        for (i, &p) in path.iter().enumerate().skip(1) {
            t.next(&show(p), i as Ns * FRAME);
            assert_eq!(t.lost(), None, "frame {i}");
            let (x, y, w) = middle(t.seen[i].1.unwrap());
            assert!(
                (x - p.0).abs() < 1.5 && (y - p.1).abs() < 1.5 && (w - 60.0).abs() < 3.0,
                "frame {i}: at {x:.1}, {y:.1}, {w:.1} wide, not {p:?}"
            );
        }
    }

    #[test]
    fn follows_a_curve_and_stands_still() {
        let path: Vec<_> = (0..60)
            .map(|i| {
                let a = i.min(40) as f64 / 10.0;
                (320.0 + 200.0 * a.sin(), 180.0 + 90.0 * (2.0 * a).sin())
            })
            .collect();
        check(&path, &[]);
    }

    /// Like a name in a list that scrolls in bursts, between others.
    #[test]
    fn follows_jumps_between_lookalikes() {
        let path = [
            (100.0, 60.0),
            (100.0, 60.0),
            (100.0, 250.0),
            (100.0, 250.0),
            (500.0, 100.0),
            (520.0, 130.0),
        ];
        let others = [(2, 200.0, 180.0, 60.0, 40.0), (3, 320.0, 60.0, 60.0, 40.0)];
        check(&path, &others);
    }

    /// Names in a list that begin the same: when the right one has scrolled
    /// away another may be taken for it, but not once the right one is back.
    #[test]
    fn goes_back_to_the_right_one_of_a_list() {
        // Row `i` differs from the others only in its last quarter.
        let show = |up: f64| {
            let mut things = Vec::new();
            for i in 0..12 {
                let y = 40.0 + i as f64 * 50.0 - up;
                if (0.0..340.0).contains(&y) {
                    things.push((1, 200.0, y, 160.0, 24.0));
                    things.push((20 + i, 300.0, y, 40.0, 24.0));
                }
            }
            picture(&things)
        };
        let ups = [
            0.0, 70.0, 140.0, 210.0, 280.0, 280.0, 220.0, 160.0, 80.0, 0.0,
        ];
        // The third row, with a bit around it.
        let start = rect(220.0, 140.0, 206.0, 28.0);
        let mut t = Tracker::new(&show(0.0), start, 0).unwrap();
        for i in 1..60 {
            let up = ups[(i / 6) as usize];
            t.next(&show(up), i as Ns * FRAME);
            if up <= 80.0 {
                let r = t.seen[i as usize].1.expect("covered");
                let (_, y, _) = middle(r);
                assert!((y - (140.0 - up)).abs() < 2.0, "frame {i}: {y}, up {up}");
            }
        }
    }

    #[test]
    fn grows_with_the_thing() {
        let show = |w: f64| picture(&[(1, 300.0, 180.0, w, w * 2.0 / 3.0)]);
        let mut t = Tracker::new(&show(60.0), rect(300.0, 180.0, 60.0, 40.0), 0).unwrap();
        for i in 1..=50 {
            let size = 60.0 * 1.015f64.powi(i); // to about twice the size
            t.next(&show(size), i as Ns * FRAME);
            let (x, y, w) = middle(t.seen[i as usize].1.unwrap());
            assert!((x - 300.0).abs() < 4.0 && (y - 180.0).abs() < 4.0);
            assert!((w - size).abs() < size * 0.08, "{w} is not {size}");
        }
    }

    #[test]
    fn hides_while_the_thing_is_out_of_the_picture() {
        // Out on the right, then after a second back in.
        let at = |i: i64| 560.0 + 8.0 * (i.min(20) - (i - 50).max(0)) as f64;
        let show = |i: i64| picture(&[(1, at(i), 180.0, 60.0, 40.0)]);
        let mut t = Tracker::new(&show(0), rect(at(0), 180.0, 60.0, 40.0), 0).unwrap();
        for i in 1..90 {
            t.next(&show(i), i as Ns * FRAME);
        }
        assert_eq!(t.lost(), None);
        for (i, s) in t.seen.iter().enumerate() {
            let left = at(i as i64) - 30.0;
            if left < W as f64 - 2.0 {
                // Every bit that shows is covered.
                let r = s.1.unwrap_or_else(|| panic!("frame {i} is not covered"));
                assert!(r.x * W as f64 <= left + 2.0, "frame {i}: {r:?} {left}");
                let right = ((left + 60.0) / W as f64).min(1.0);
                assert!(r.x + r.w > right - 0.005, "frame {i}: {r:?}");
            }
        }
        assert!(t.seen[30].1.is_none(), "hidden while it is out");
        let keys = t.keys();
        assert!(keys.iter().any(|k| !k.visible) && keys.last().unwrap().visible);
    }

    #[test]
    fn waits_where_the_thing_vanished_until_it_is_back() {
        let start = rect(300.0, 180.0, 60.0, 40.0);
        let with = picture(&[(1, 300.0, 180.0, 60.0, 40.0)]);
        let without = picture(&[]);
        let elsewhere = picture(&[(1, 100.0, 100.0, 60.0, 40.0)]);
        let mut t = Tracker::new(&with, start, 0).unwrap();
        for i in 1..110 {
            t.next(if i < 10 { &with } else { &without }, i * FRAME);
        }
        assert_eq!(t.lost(), Some(Lost::Gone(10 * FRAME)));
        // Still covered at the last place.
        let (x, y, _) = middle(t.seen.last().unwrap().1.unwrap());
        assert!((x - 300.0).abs() < 1.5 && (y - 180.0).abs() < 1.5);
        // Nothing moved, so there is little to remember.
        assert!(t.keys().len() < 6);
        for i in 110..120 {
            t.next(&elsewhere, i * FRAME);
        }
        // From the first picture on, though not every one was searched.
        for s in &t.seen[110..] {
            let (x, y, _) = middle(s.1.unwrap());
            assert!((x - 100.0).abs() < 1.5 && (y - 100.0).abs() < 1.5);
        }
        assert!(matches!(t.lost(), Some(Lost::Between(from, _)) if from == 10 * FRAME));
    }

    #[test]
    fn a_plain_spot_is_refused() {
        let grey = Picture {
            width: W,
            height: H,
            data: vec![90; W * H],
        };
        assert!(Tracker::new(&grey, rect(300.0, 180.0, 60.0, 40.0), 0).is_err());
    }

    #[test]
    fn few_points_stay_close_to_every_frame() {
        let seen: Vec<Seen> = (0..200)
            .map(|i| {
                let a = i as f64 / 30.0;
                let r = rect(320.0 + 200.0 * a.sin(), 180.0, 60.0, 40.0);
                (i as Ns * FRAME, Some(r))
            })
            .collect();
        let k = keys(&seen, 0.001, 0.001);
        assert!(k.len() < 80, "{} points", k.len());
        assert_eq!(k.last().unwrap().t, 199 * FRAME - EARLY);
    }
}
