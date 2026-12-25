//! "Zoom and crop": the part of a clip's picture that fills the screen.
//! Plain Rust, no GStreamer.
//!
//! The part is a frame on the clip's own picture, in fractions of it (0 to
//! 1). It always has the shape of the finished video, so the picture is
//! never stretched.

use crate::model::Rect;

/// The smallest frame is this many times smaller than the biggest one.
pub const MAX_ZOOM: f64 = 10.0;

/// A picture and the screen it is shown on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shapes {
    /// Width / height of the clip's picture.
    pub picture: f64,
    /// Width / height of the finished video.
    pub screen: f64,
}

impl Shapes {
    /// Width / height of a frame, counted in fractions of the picture.
    fn ratio(self) -> f64 {
        self.screen / self.picture
    }

    /// The biggest frame on the picture, in its middle.
    pub fn biggest(self) -> Rect {
        self.inside(Rect {
            x: 0.0,
            y: 0.0,
            w: 1.0,
            h: 1.0,
        })
    }

    /// The biggest frame that fits inside `r`, in its middle. A frame that
    /// already has the right shape stays as it is.
    pub fn inside(self, r: Rect) -> Rect {
        let w = r.w.min(r.h * self.ratio());
        let h = w / self.ratio();
        Rect {
            x: r.x + (r.w - w) / 2.0,
            y: r.y + (r.h - h) / 2.0,
            w,
            h,
        }
    }

    /// How many times bigger things look than with the biggest frame.
    pub fn zoom(self, frame: Rect) -> f64 {
        self.biggest().w / frame.w
    }

    /// The frame dragged out from the point `from` to the point `to`. `from`
    /// stays put, unless there is no room for the smallest frame there.
    pub fn drag(self, from: (f64, f64), to: (f64, f64)) -> Rect {
        let ratio = self.ratio();
        let from = (from.0.clamp(0.0, 1.0), from.1.clamp(0.0, 1.0));
        let (left, up) = (to.0 < from.0, to.1 < from.1);
        let room = |at: f64, back: bool| if back { at } else { 1.0 - at };
        let w = (to.0 - from.0)
            .abs()
            .max((to.1 - from.1).abs() * ratio)
            .min(room(from.0, left))
            .min(room(from.1, up) * ratio)
            .max(self.biggest().w / MAX_ZOOM);
        let h = w / ratio;
        moved(
            Rect {
                x: if left { from.0 - w } else { from.0 },
                y: if up { from.1 - h } else { from.1 },
                w,
                h,
            },
            0.0,
            0.0,
        )
    }

    /// How many pixels to cut off a picture of `size` pixels:
    /// (left, top, right, bottom).
    pub fn cut_off(self, frame: Rect, size: (u32, u32)) -> [i32; 4] {
        let r = self.inside(frame);
        // Even numbers, because colours are stored for 2 x 2 pixels.
        let along = |at: f64, len: f64, full: u32| {
            let full = full as i32;
            let even = |v: f64| (v * full as f64 / 2.0).round() as i32 * 2;
            let len = even(len).clamp(2, full.max(2));
            let start = even(at).clamp(0, (full - len).max(0));
            (start, (full - len - start).max(0))
        };
        let (left, right) = along(r.x, r.w, size.0);
        let (top, bottom) = along(r.y, r.h, size.1);
        [left, top, right, bottom]
    }
}

/// The frame moved by (dx, dy), kept on the picture.
pub fn moved(r: Rect, dx: f64, dy: f64) -> Rect {
    Rect {
        x: (r.x + dx).clamp(0.0, (1.0 - r.w).max(0.0)),
        y: (r.y + dy).clamp(0.0, (1.0 - r.h).max(0.0)),
        ..r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDE: f64 = 16.0 / 9.0;

    fn check(s: Shapes, r: Rect) {
        let shape = r.w * s.picture / r.h;
        assert!((shape - s.screen).abs() < 1e-9, "{s:?} {r:?}");
        let e = 1e-9;
        assert!(r.x >= -e && r.y >= -e, "{s:?} {r:?}");
        assert!(r.x + r.w <= 1.0 + e && r.y + r.h <= 1.0 + e, "{s:?} {r:?}");
        assert!(s.zoom(r) <= MAX_ZOOM + 1e-6 && s.zoom(r) >= 1.0 - e);
    }

    #[test]
    fn frames_keep_the_screen_shape_and_stay_on_the_picture() {
        for picture in [WIDE, 4.0 / 3.0, 9.0 / 16.0, 3.0] {
            for screen in [WIDE, 9.0 / 16.0] {
                let s = Shapes { picture, screen };
                check(s, s.biggest());
                let steps = [-0.3, 0.0, 0.03, 0.4, 0.98, 1.0, 1.4];
                for a in steps {
                    for b in steps {
                        for c in steps {
                            for d in steps {
                                check(s, s.drag((a, b), (c, d)));
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn dragging_keeps_the_first_corner() {
        let s = Shapes {
            picture: WIDE,
            screen: WIDE,
        };
        let r = s.drag((0.2, 0.3), (0.6, 0.5));
        assert_eq!((r.x, r.y), (0.2, 0.3));
        assert!((r.w - 0.4).abs() < 1e-9 && (s.zoom(r) - 2.5).abs() < 1e-9);
        // Up and to the left.
        let r = s.drag((0.6, 0.7), (0.2, 0.6));
        assert!((r.x + r.w - 0.6).abs() < 1e-9 && (r.y + r.h - 0.7).abs() < 1e-9);
    }

    #[test]
    fn cuts_off_whole_pixels() {
        let s = Shapes {
            picture: WIDE,
            screen: WIDE,
        };
        let half = Rect {
            x: 0.25,
            y: 0.5,
            w: 0.5,
            h: 0.5,
        };
        assert_eq!(s.cut_off(half, (1920, 1080)), [480, 540, 480, 0]);
        assert_eq!(s.cut_off(s.biggest(), (1920, 1080)), [0; 4]);
        // A tall photo on a wide screen loses its top and bottom.
        let tall = Shapes {
            picture: 0.5,
            screen: 2.0,
        };
        assert_eq!(tall.cut_off(tall.biggest(), (1000, 2000)), [0, 750, 0, 750]);
    }
}
