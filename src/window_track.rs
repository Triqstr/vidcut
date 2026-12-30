//! Menu ▸ Cover and follow: draw a box around something on the preview and
//! the box follows it. Finding it in each frame is in `track.rs`.

use std::time::Duration;

use gtk::prelude::*;
use gtk::{cairo, glib};

use super::VidCutWindow;
use crate::engine::{Followed, Following};
use crate::model::{CoverBox, Ns, Rect, format_time};
use crate::track::Lost;

/// Smaller than this (in screen pixels) is a click, not a box.
const SMALLEST: f64 = 8.0;

/// A box being drawn on the picture.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum BoxDraw {
    /// Waiting for the mouse button.
    Ready,
    /// From one corner to the other, in fractions of the picture.
    Drawing((f64, f64), (f64, f64)),
}

/// The box between two corners, kept inside the picture.
fn between(a: (f64, f64), b: (f64, f64)) -> Rect {
    let side = |a: f64, b: f64| {
        let (a, b) = (a.clamp(0.0, 1.0), b.clamp(0.0, 1.0));
        (a.min(b), (a - b).abs())
    };
    let ((x, w), (y, h)) = (side(a.0, b.0), side(a.1, b.1));
    Rect { x, y, w, h }
}

/// Following in progress, and its window.
pub(super) struct Tracking {
    following: Following,
    dialog: gtk::Window,
    bar: gtk::ProgressBar,
    target: Target,
}

/// Which box follows.
#[derive(Clone, Copy)]
enum Target {
    /// A new one, shown until this moment.
    New(Option<Ns>),
    /// This one, up to this moment.
    Box(u64, Option<Ns>),
}

impl VidCutWindow {
    /// The next drag on the picture draws a box, and it follows what is in it.
    pub(super) fn cover_and_follow(&self) {
        if self.inner.model.borrow().is_empty() {
            self.set_status("Import a video first.");
            return;
        }
        // What you draw around must not run away.
        if self.inner.playing.get() {
            self.toggle_play();
        }
        {
            let mut view = self.inner.view.borrow_mut();
            view.box_draw = Some(BoxDraw::Ready);
            view.box_sel = None;
            view.title_sel = None;
            view.selection.clear();
        }
        self.update_actions();
        self.set_status(
            "Drag a box around the thing you want to cover, a little bigger than the thing \
             itself. Esc cancels.",
        );
        self.inner.area.queue_draw();
        self.inner.box_area.set_cursor_from_name(Some("crosshair"));
        self.inner.box_area.queue_draw();
    }

    /// Leaves drawing. Returns false if no box was being drawn.
    pub(super) fn stop_drawing_box(&self) -> bool {
        let was = self.inner.view.borrow_mut().box_draw.take().is_some();
        if was {
            self.inner.box_area.set_cursor_from_name(None);
            self.inner.box_area.queue_draw();
        }
        was
    }

    pub(super) fn drawing_box(&self) -> bool {
        self.inner.view.borrow().box_draw.is_some()
    }

    /// Starts drawing at (x, y) on the preview. Returns false when a drag
    /// there doesn't draw a box.
    pub(super) fn draw_begin(&self, x: f64, y: f64) -> bool {
        if !self.drawing_box() {
            return false;
        }
        let area = &self.inner.box_area;
        if let Some((left, top, w, h)) = self.video_rect(area.width() as f64, area.height() as f64)
        {
            let at = ((x - left) / w, (y - top) / h);
            self.inner.view.borrow_mut().box_draw = Some(BoxDraw::Drawing(at, at));
        }
        true
    }

    pub(super) fn draw_update(&self, dx: f64, dy: f64) -> bool {
        let area = &self.inner.box_area;
        let rect = self.video_rect(area.width() as f64, area.height() as f64);
        let mut view = self.inner.view.borrow_mut();
        let (Some(BoxDraw::Drawing(from, _)), Some((_, _, w, h))) = (view.box_draw, rect) else {
            return view.box_draw.is_some();
        };
        let to = (from.0 + dx / w, from.1 + dy / h);
        view.box_draw = Some(BoxDraw::Drawing(from, to));
        drop(view);
        area.queue_draw();
        true
    }

    pub(super) fn draw_end(&self) -> bool {
        let area = &self.inner.box_area;
        let draw = self.inner.view.borrow().box_draw;
        let rect = self.video_rect(area.width() as f64, area.height() as f64);
        let (Some(BoxDraw::Drawing(a, b)), Some((_, _, w, h))) = (draw, rect) else {
            return draw.is_some();
        };
        let r = between(a, b);
        if r.w * w < SMALLEST || r.h * h < SMALLEST {
            self.inner.view.borrow_mut().box_draw = Some(BoxDraw::Ready);
            area.queue_draw();
            self.set_status(
                "Hold the mouse button down and drag from one corner of the thing to the other. \
                 Esc cancels.",
            );
            return true;
        }
        self.stop_drawing_box();
        let until = {
            let view = self.inner.view.borrow();
            let marked = view.marked_range();
            marked.filter(|r| (r.0..r.1).contains(&view.playhead))
        };
        self.start_following(r.clamped(), Target::New(until.map(|r| r.1)));
        true
    }

    /// The box being drawn, or how to draw one.
    pub(super) fn draw_new_box(&self, cr: &cairo::Context, width: f64, height: f64) {
        let Ok(draw) = self.inner.view.try_borrow().map(|v| v.box_draw) else {
            return;
        };
        let (Some(draw), Some((left, top, w, h))) = (draw, self.video_rect(width, height)) else {
            return;
        };
        match draw {
            BoxDraw::Ready => {
                let layout = self
                    .inner
                    .box_area
                    .create_pango_layout(Some("Draw a box around the thing to cover"));
                let (tw, th) = layout.pixel_size();
                let (tw, th) = (tw as f64, th as f64);
                let (x, y) = (left + (w - tw) / 2.0, top + 14.0);
                cr.set_source_rgba(0.0, 0.0, 0.0, 0.75);
                cr.rectangle(x - 12.0, y - 6.0, tw + 24.0, th + 12.0);
                cr.fill().ok();
                cr.set_source_rgb(1.0, 1.0, 1.0);
                cr.move_to(x, y);
                pangocairo::functions::show_layout(cr, &layout);
            }
            BoxDraw::Drawing(a, b) => {
                let r = between(a, b);
                let (x, y) = (left + r.x * w, top + r.y * h);
                for (shade, line) in [(0.0, 4.0), (1.0, 2.0)] {
                    cr.set_source_rgb(shade, shade, shade);
                    cr.set_line_width(line);
                    cr.rectangle(x, y, r.w * w, r.h * h);
                    cr.stroke().ok();
                }
            }
        }
    }

    /// The selected box follows what is under it now, from the red line on.
    pub(super) fn follow_from_here(&self) {
        let Some(b) = self.selected_box() else {
            self.set_status("Click a box on the picture to select it first.");
            return;
        };
        if self.inner.playing.get() {
            self.toggle_play();
        }
        let (t, marked) = {
            let view = self.inner.view.borrow();
            (view.playhead, view.marked_range())
        };
        let end = self.inner.model.borrow().duration();
        if !b.shows_at(t, end) {
            self.set_status("Put the red line where the box shows first.");
            return;
        }
        let until = marked.filter(|r| (r.0..r.1).contains(&t)).map(|r| r.1);
        self.start_following(b.rect_at(t), Target::Box(b.id, until));
    }

    fn start_following(&self, rect: Rect, target: Target) {
        let inner = &self.inner;
        if inner.tracking.borrow().is_some() {
            return;
        }
        let started = {
            let model = inner.model.borrow();
            let end = model.duration();
            let until = match target {
                Target::New(until) => until.unwrap_or(end),
                Target::Box(id, until) => {
                    let shown = model.cover_box(id).map_or(end, |b| b.end_in(end));
                    until.unwrap_or(end).min(shown)
                }
            };
            Following::start(&model, rect, inner.view.borrow().playhead, until)
        };
        let following = match started {
            Ok(f) => f,
            Err(e) => {
                self.set_status(&e);
                return;
            }
        };

        let bar = gtk::ProgressBar::builder().show_text(true).build();
        let stop = gtk::Button::with_label("Stop here");
        stop.set_tooltip_text(Some("Keep what was followed so far"));
        let cancel = gtk::Button::with_label("Cancel");
        // So that a stray Space or Enter doesn't stop it.
        stop.set_focusable(false);
        cancel.set_focusable(false);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::End);
        buttons.append(&stop);
        buttons.append(&cancel);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.set_margin_top(18);
        content.set_margin_bottom(18);
        content.set_margin_start(18);
        content.set_margin_end(18);
        content.append(&gtk::Label::new(Some("Following it through the video…")));
        content.append(&bar);
        content.append(&buttons);
        let dialog = gtk::Window::builder()
            .title("Cover and follow")
            .transient_for(&inner.window)
            .modal(true)
            .default_width(380)
            .resizable(false)
            .deletable(false)
            .child(&content)
            .build();
        let w = self.weak();
        stop.connect_clicked(move |_| {
            if let Some(this) = Self::from_weak(&w)
                && let Some(t) = this.inner.tracking.borrow().as_ref()
            {
                t.following.stop();
            }
        });
        let w = self.weak();
        cancel.connect_clicked(move |_| {
            if let Some(this) = Self::from_weak(&w)
                && this.end_following().is_some()
            {
                this.set_status("Cancelled: nothing changed.");
            }
        });

        let w = self.weak();
        glib::timeout_add_local(Duration::from_millis(100), move || {
            let Some(this) = Self::from_weak(&w) else {
                return glib::ControlFlow::Break;
            };
            let result = match this.inner.tracking.borrow().as_ref() {
                None => return glib::ControlFlow::Break,
                Some(t) => {
                    let p = t.following.progress();
                    t.bar.set_fraction(p);
                    t.bar.set_text(Some(&format!("{:.0}%", p * 100.0)));
                    t.following.result()
                }
            };
            let Some(result) = result else {
                return glib::ControlFlow::Continue;
            };
            if let Some(target) = this.end_following() {
                match result {
                    Ok(found) => this.followed(target, found),
                    Err(e) => this.set_status(&e),
                }
            }
            glib::ControlFlow::Break
        });
        dialog.present();
        *inner.tracking.borrow_mut() = Some(Tracking {
            following,
            dialog,
            bar,
            target,
        });
    }

    /// Stops following and closes its window.
    fn end_following(&self) -> Option<Target> {
        let done = self.inner.tracking.borrow_mut().take()?;
        done.dialog.destroy();
        Some(done.target)
    }

    /// Puts what was found into the box.
    fn followed(&self, target: Target, found: Followed) {
        let Followed {
            keys,
            lost,
            stopped,
        } = found;
        let Some(first) = keys.first().copied() else {
            return;
        };
        let mut id = None;
        let done = match target {
            Target::New(end) => {
                let mut b = CoverBox {
                    id: 0,
                    x: first.x,
                    y: first.y,
                    w: first.w,
                    h: first.h,
                    color: 0x000000,
                    round: false,
                    start: first.t,
                    end,
                    keys: Vec::new(),
                };
                b.follow(keys, None);
                self.run_edit("", |m, _| m.add_box(b).map(|new| id = Some(new)))
            }
            Target::Box(which, until) => {
                id = Some(which);
                self.run_edit("", |m, _| m.change_box(which, |b| b.follow(keys, until)))
            }
        };
        if !done {
            return;
        }
        {
            let mut view = self.inner.view.borrow_mut();
            view.box_sel = id;
            view.title_sel = None;
            view.selection.clear();
        }
        let again = "drag the box over it there and choose Menu ▸ Follow from here (Shift+C)";
        let (text, go) = match lost {
            None if let Some(t) = stopped => (
                format!(
                    "Stopped at {}: from there on the box stays where it is. To go on, choose \
                     Menu ▸ Follow from here (Shift+C).",
                    format_time(t)
                ),
                Some(t),
            ),
            None => (
                "The box follows it now. Play it to check. If the box slips off somewhere, stop \
                 there, drag it back and choose Menu ▸ Follow from here (Shift+C)."
                    .to_string(),
                None,
            ),
            Some(Lost::Left(t)) => (
                format!(
                    "The box follows it until it leaves the picture at {}, and is hidden after \
                     that. Play it to check.",
                    format_time(t)
                ),
                None,
            ),
            Some(Lost::Gone(t)) => (
                format!(
                    "The editor lost sight of it at {}, so the box waits there. If you still see it, \
                     {again}. If it is gone, choose Hide box from here.",
                    format_time(t)
                ),
                Some(t),
            ),
            Some(Lost::Between(from, to)) => (
                format!(
                    "The box follows it, but the editor could not see it from {} to {}: the box waits \
                     there. If you do see it, {again}.",
                    format_time(from),
                    format_time(to)
                ),
                Some(from),
            ),
        };
        if let Some(t) = go {
            self.seek(t);
        }
        self.set_status(&text);
        self.update_actions();
        self.inner.area.queue_draw();
        self.inner.box_area.queue_draw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_box_can_be_drawn_from_any_corner() {
        let want = Rect {
            x: 0.25,
            y: 0.5,
            w: 0.5,
            h: 0.25,
        };
        for (a, b) in [
            ((0.25, 0.5), (0.75, 0.75)),
            ((0.75, 0.75), (0.25, 0.5)),
            ((0.75, 0.5), (0.25, 0.75)),
        ] {
            assert_eq!(between(a, b), want);
        }
        // Outside the picture is cut off.
        assert_eq!(
            between((-0.5, 0.5), (0.5, 2.0)),
            between((0.0, 0.5), (0.5, 1.0))
        );
    }
}
