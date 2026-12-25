//! Cover boxes on the video preview: add, select, drag to move, drag the
//! corner to resize, change colour, delete.

use gtk::gdk;
use gtk::prelude::*;

use super::VidCutWindow;
use crate::model::{CoverBox, Rect, SECOND};

/// How close (in screen pixels) to a box's bottom-right corner counts as
/// grabbing the corner.
const CORNER: f64 = 14.0;

/// What a drag on the preview is doing.
/// Which box, and where it is being dragged to.
#[derive(Clone, Copy)]
pub(crate) enum BoxDrag {
    Move(u64, Rect),
    Resize(u64, Rect),
}

/// A box as seen at the red line.
#[derive(Clone, Copy)]
struct Seen {
    id: u64,
    rect: Rect,
    color: u32,
    round: bool,
    visible: bool,
}

/// The outline of a box: a rectangle or an oval.
fn outline(cr: &gtk::cairo::Context, round: bool, x: f64, y: f64, w: f64, h: f64) {
    if !round {
        cr.rectangle(x, y, w, h);
        return;
    }
    cr.save().ok();
    cr.translate(x + w / 2.0, y + h / 2.0);
    cr.scale((w / 2.0).max(0.1), (h / 2.0).max(0.1));
    cr.new_path();
    cr.arc(0.0, 0.0, 1.0, 0.0, std::f64::consts::TAU);
    cr.restore().ok();
}

impl VidCutWindow {
    pub(super) fn connect_boxes(&self) {
        let area = &self.inner.box_area;
        let w = self.weak();
        area.set_draw_func(move |_, cr, width, height| {
            if let Some(this) = Self::from_weak(&w) {
                this.draw_boxes(cr, width as f64, height as f64);
                this.draw_titles(cr, width as f64, height as f64);
                this.draw_new_box(cr, width as f64, height as f64);
            }
        });

        let drag = gtk::GestureDrag::new();
        let w = self.weak();
        drag.connect_drag_begin(move |g, x, y| {
            let Some(this) = Self::from_weak(&w) else {
                return;
            };
            if this.draw_begin(x, y) {
                // Drawing a box around something to follow.
            } else if this.title_drag_begin(x, y) {
                this.update_actions();
                this.inner.area.queue_draw();
                this.inner.box_area.queue_draw();
            } else if !this.box_drag_begin(x, y) {
                // Not on a box: let clicks on the picture do nothing else.
                g.set_state(gtk::EventSequenceState::Denied);
            }
        });
        let w = self.weak();
        drag.connect_drag_update(move |_, dx, dy| {
            if let Some(this) = Self::from_weak(&w)
                && !this.draw_update(dx, dy)
                && !this.title_drag_update(dx, dy)
            {
                this.box_drag_update(dx, dy);
            }
        });
        let w = self.weak();
        drag.connect_drag_end(move |_, _, _| {
            if let Some(this) = Self::from_weak(&w)
                && !this.draw_end()
                && !this.title_drag_end()
            {
                this.box_drag_end();
            }
        });
        area.add_controller(drag);

        // Double-click a title to change it.
        let click = gtk::GestureClick::new();
        let w = self.weak();
        click.connect_released(move |_, n, x, y| {
            if let Some(this) = Self::from_weak(&w)
                && n == 2
                && this.title_at(x, y).is_some()
            {
                this.edit_title();
            }
        });
        area.add_controller(click);

        // Cursor: arrows on a selected box's corner, a hand over boxes.
        let motion = gtk::EventControllerMotion::new();
        let w = self.weak();
        motion.connect_motion(move |_, x, y| {
            let Some(this) = Self::from_weak(&w) else {
                return;
            };
            if this.drawing_box() {
                this.inner.box_area.set_cursor_from_name(Some("crosshair"));
                return;
            }
            if let Some((_, corner)) = this.title_at(x, y) {
                let name = if corner { "nwse-resize" } else { "grab" };
                this.inner.box_area.set_cursor_from_name(Some(name));
                return;
            }
            let cursor = match this.box_at(x, y).map(|(b, c)| (b.id, c)) {
                Some((_, true)) => "nwse-resize",
                Some((_, false)) => "grab",
                None => "default",
            };
            this.inner.box_area.set_cursor_from_name(Some(cursor));
        });
        area.add_controller(motion);
    }

    /// Where the video sits inside the preview: (left, top, width, height).
    pub(super) fn video_rect(&self, width: f64, height: f64) -> Option<(f64, f64, f64, f64)> {
        // The engine is busy (borrowed) while it updates: draw nothing then.
        let f = self.inner.engine.try_borrow().ok()?.format()?;
        let (fw, fh) = (f.width.max(1) as f64, f.height.max(1) as f64);
        let scale = (width / fw).min(height / fh);
        let (w, h) = (fw * scale, fh * scale);
        Some(((width - w) / 2.0, (height - h) / 2.0, w, h))
    }

    /// Boxes during their time at the red line (also switched-off ones, so
    /// they can be selected), the dragged one as it is being dragged.
    fn visible_boxes(&self) -> Vec<Seen> {
        let (Ok(model), Ok(view)) = (self.inner.model.try_borrow(), self.inner.view.try_borrow())
        else {
            return Vec::new();
        };
        let (t, d) = (view.playhead, model.duration());
        model
            .boxes()
            .iter()
            .filter(|b| b.shows_at(t, d))
            .map(|b| Seen {
                id: b.id,
                rect: match view.box_drag {
                    Some(BoxDrag::Move(id, r) | BoxDrag::Resize(id, r)) if id == b.id => r,
                    _ => b.rect_at(t),
                },
                color: b.color,
                round: b.round,
                visible: b.visible_at(t),
            })
            .collect()
    }

    fn draw_boxes(&self, cr: &gtk::cairo::Context, width: f64, height: f64) {
        let Some((left, top, w, h)) = self.video_rect(width, height) else {
            return;
        };
        let (selected, dragging) = match self.inner.view.try_borrow() {
            Ok(view) => (view.box_sel, view.box_drag.is_some()),
            Err(_) => return,
        };
        for b in self.visible_boxes() {
            let r = b.rect;
            let (x, y, bw, bh) = (left + r.x * w, top + r.y * h, r.w * w, r.h * h);
            let is_sel = selected == Some(b.id);
            if !b.visible {
                // Switched off here: a faint dotted outline, so it can still
                // be found and switched on again.
                if is_sel || !dragging {
                    cr.set_source_rgba(1.0, 1.0, 1.0, if is_sel { 0.9 } else { 0.45 });
                    cr.set_line_width(1.0);
                    cr.set_dash(&[2.0, 4.0], 0.0);
                    outline(cr, b.round, x + 0.5, y + 0.5, bw - 1.0, bh - 1.0);
                    cr.stroke().ok();
                    cr.set_dash(&[], 0.0);
                }
                if !is_sel {
                    continue;
                }
            }
            // While dragging, the preview still shows the old place: draw
            // the box itself at the new one.
            if dragging && is_sel && b.visible {
                let c = b.color;
                cr.set_source_rgb(
                    ((c >> 16) & 0xff) as f64 / 255.0,
                    ((c >> 8) & 0xff) as f64 / 255.0,
                    (c & 0xff) as f64 / 255.0,
                );
                outline(cr, b.round, x, y, bw, bh);
                cr.fill().ok();
            }
            if !b.visible {
                continue;
            }
            // Outline in white over black so it shows on any colour.
            for (shade, width, dash) in [(0.0, 3.0, false), (1.0, 1.0, !is_sel)] {
                cr.set_source_rgb(shade, shade, shade);
                cr.set_line_width(if is_sel { width + 1.0 } else { width });
                cr.set_dash(if dash { &[4.0, 3.0][..] } else { &[][..] }, 0.0);
                outline(cr, b.round, x + 0.5, y + 0.5, bw - 1.0, bh - 1.0);
                cr.stroke().ok();
            }
            cr.set_dash(&[], 0.0);
            if is_sel {
                // The corner grip for resizing.
                cr.rectangle(x + bw - 10.0, y + bh - 10.0, 10.0, 10.0);
                cr.set_source_rgb(1.0, 1.0, 1.0);
                cr.fill_preserve().ok();
                cr.set_source_rgb(0.0, 0.0, 0.0);
                cr.set_line_width(1.0);
                cr.stroke().ok();
            }
        }
    }

    /// The topmost box under (x, y), and whether it is its corner.
    fn box_at(&self, x: f64, y: f64) -> Option<(Seen, bool)> {
        let a = &self.inner.box_area;
        let (left, top, w, h) = self.video_rect(a.width() as f64, a.height() as f64)?;
        self.visible_boxes().into_iter().rev().find_map(|b| {
            let r = b.rect;
            let (bx, by, bw, bh) = (left + r.x * w, top + r.y * h, r.w * w, r.h * h);
            let corner = (x - (bx + bw)).abs() <= CORNER && (y - (by + bh)).abs() <= CORNER;
            let inside = x >= bx && x <= bx + bw && y >= by && y <= by + bh;
            (inside || corner).then_some((b, corner))
        })
    }

    fn box_drag_begin(&self, x: f64, y: f64) -> bool {
        let hit = self.box_at(x, y);
        {
            let mut view = self.inner.view.borrow_mut();
            view.box_sel = hit.map(|(b, _)| b.id);
            view.box_drag = hit.map(|(b, corner)| {
                if corner {
                    BoxDrag::Resize(b.id, b.rect)
                } else {
                    BoxDrag::Move(b.id, b.rect)
                }
            });
            if hit.is_some() {
                // A box and clips are not selected together.
                view.selection.clear();
                view.title_sel = None;
                view.gap = None;
            }
        }
        if hit.is_some() {
            self.set_status(
                "Box selected. Drag it to move it, drag its corner to resize it. For something \
                 that moves: move the red line on and drag the box again, it glides in between.",
            );
        }
        self.update_actions();
        self.inner.area.queue_draw();
        self.inner.box_area.queue_draw();
        hit.is_some()
    }

    fn box_drag_update(&self, dx: f64, dy: f64) {
        let a = &self.inner.box_area;
        let Some((_, _, w, h)) = self.video_rect(a.width() as f64, a.height() as f64) else {
            return;
        };
        let (fx, fy) = (dx / w, dy / h);
        let mut view = self.inner.view.borrow_mut();
        let Some(drag) = view.box_drag else { return };
        let model = self.inner.model.borrow();
        let id = match drag {
            BoxDrag::Move(id, _) | BoxDrag::Resize(id, _) => id,
        };
        let Some(orig) = model.cover_box(id).map(|b| b.rect_at(view.playhead)) else {
            return;
        };
        view.box_drag = Some(match drag {
            BoxDrag::Move(..) => BoxDrag::Move(
                id,
                Rect {
                    x: orig.x + fx,
                    y: orig.y + fy,
                    ..orig
                }
                .clamped(),
            ),
            BoxDrag::Resize(..) => BoxDrag::Resize(
                id,
                Rect {
                    w: (orig.w + fx).min(1.0 - orig.x),
                    h: (orig.h + fy).min(1.0 - orig.y),
                    ..orig
                }
                .clamped(),
            ),
        });
        drop(view);
        drop(model);
        self.inner.box_area.queue_draw();
    }

    fn box_drag_end(&self) {
        let (drag, t) = {
            let mut view = self.inner.view.borrow_mut();
            (view.box_drag.take(), view.playhead)
        };
        let Some(BoxDrag::Move(id, rect) | BoxDrag::Resize(id, rect)) = drag else {
            return;
        };
        let moved = self
            .inner
            .model
            .borrow()
            .cover_box(id)
            .is_some_and(|b| b.rect_at(t) != rect);
        if moved {
            let follows = self
                .inner
                .model
                .borrow()
                .cover_box(id)
                .is_some_and(|b| b.keys.iter().any(|k| k.t.abs_diff(t) < SECOND / 4));
            self.run_edit(
                if follows {
                    "Box placed here, for this moment only. To follow the thing again from here, \
                     choose Menu ▸ Follow from here (Shift+C)."
                } else {
                    "Box placed here. For something that moves: move the red line on and drag the \
                     box again, or choose Menu ▸ Follow from here (Shift+C)."
                },
                |m, _| m.change_box(id, |b| b.place_at(t, rect)),
            );
        }
        self.inner.box_area.queue_draw();
    }

    /// Adds a black box in the middle of the picture. It shows during the
    /// marked range, or for the whole video if nothing is marked.
    pub(super) fn add_box(&self) {
        if self.inner.model.borrow().is_empty() {
            self.set_status("Import a video or picture first: boxes go over the picture.");
            return;
        }
        let (start, end) = match self.inner.view.borrow().marked_range() {
            Some((a, b)) => (a, Some(b)),
            None => (0, None),
        };
        let b = CoverBox {
            id: 0,
            x: 0.35,
            y: 0.35,
            w: 0.3,
            h: 0.3,
            color: 0x000000,
            round: false,
            start,
            end,
            keys: Vec::new(),
        };
        let mut new_id = None;
        let when = if end.is_some() {
            "It shows during the marked range."
        } else {
            "It shows for the whole video (mark a range with I and O first to limit it)."
        };
        if self.run_edit(
            &format!("Box added. Drag it to move it, drag its corner to resize it. {when}"),
            |m, _| m.add_box(b.clone()).map(|id| new_id = Some(id)),
        ) {
            {
                let mut view = self.inner.view.borrow_mut();
                view.box_sel = new_id;
                view.title_sel = None;
                view.selection.clear();
                // Show it: put the red line where it starts if it is elsewhere.
                if view.playhead < start || end.is_some_and(|e| view.playhead >= e) {
                    drop(view);
                    self.seek(start);
                }
            }
            self.update_actions();
            self.inner.box_area.queue_draw();
        }
    }

    pub(super) fn selected_box(&self) -> Option<CoverBox> {
        let id = self.inner.view.borrow().box_sel?;
        self.inner.model.borrow().cover_box(id).cloned()
    }

    pub(super) fn delete_box(&self) {
        let Some(b) = self.selected_box() else {
            self.set_status("Click a box on the picture to select it first.");
            return;
        };
        if self.run_edit("Box deleted.", |m, _| m.delete_box(b.id)) {
            self.inner.view.borrow_mut().box_sel = None;
            self.update_actions();
            self.inner.box_area.queue_draw();
        }
    }

    /// Sets when the selected box shows: the marked range, or the whole video.
    pub(super) fn box_time(&self) {
        let Some(b) = self.selected_box() else {
            self.set_status("Click a box on the picture to select it first.");
            return;
        };
        let (start, end, done) = match self.inner.view.borrow().marked_range() {
            Some((a, e)) => (a, Some(e), "The box now shows during the marked range."),
            None => (0, None, "The box now shows for the whole video."),
        };
        self.run_edit(done, |m, _| {
            m.update_box(CoverBox {
                start,
                end,
                ..b.clone()
            })
        });
        self.inner.box_area.queue_draw();
    }

    pub(super) fn box_colour(&self) {
        let Some(b) = self.selected_box() else {
            self.set_status("Click a box on the picture to select it first.");
            return;
        };
        let c = b.color;
        let current = gdk::RGBA::new(
            ((c >> 16) & 0xff) as f32 / 255.0,
            ((c >> 8) & 0xff) as f32 / 255.0,
            (c & 0xff) as f32 / 255.0,
            1.0,
        );
        let dialog = gtk::ColorDialog::builder()
            .title("Box colour")
            .with_alpha(false)
            .modal(true)
            .build();
        let w = self.weak();
        dialog.choose_rgba(
            Some(&self.inner.window),
            Some(&current),
            gtk::gio::Cancellable::NONE,
            move |result| {
                let (Some(this), Ok(rgba)) = (Self::from_weak(&w), result) else {
                    return;
                };
                let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
                let color =
                    (byte(rgba.red()) << 16) | (byte(rgba.green()) << 8) | byte(rgba.blue());
                this.run_edit("Box colour changed.", |m, _| {
                    m.update_box(CoverBox { color, ..b.clone() })
                });
                this.inner.box_area.queue_draw();
            },
        );
    }

    /// Makes the selected box round, or square again.
    pub(super) fn box_round(&self) {
        let Some(b) = self.selected_box() else {
            self.set_status("Click a box on the picture to select it first.");
            return;
        };
        let round = !b.round;
        let done = if round {
            "The box is round now. Its corners show again, so check that it still covers everything. \
             Choose the menu item again for a normal box."
        } else {
            "The box is a normal box again."
        };
        self.run_edit(done, |m, _| m.change_box(b.id, |b| b.round = round));
        self.inner.box_area.queue_draw();
    }

    /// Switches the selected box off (or on) from the red line onwards.
    pub(super) fn box_show(&self, visible: bool) {
        let Some(b) = self.selected_box() else {
            self.set_status("Click a box on the picture to select it first.");
            return;
        };
        let t = self.inner.view.borrow().playhead;
        let done = if visible {
            "The box shows again from here."
        } else {
            "The box is hidden from here (a dotted outline shows where it is). Use Show box from here to bring it back."
        };
        self.run_edit(done, |m, _| m.change_box(b.id, |b| b.show_from(t, visible)));
        self.update_actions();
        self.inner.box_area.queue_draw();
    }

    /// Makes the selected box stand still where it is at the red line.
    pub(super) fn box_still(&self) {
        let Some(b) = self.selected_box() else {
            self.set_status("Click a box on the picture to select it first.");
            return;
        };
        let t = self.inner.view.borrow().playhead;
        self.run_edit("The box stays still now.", |m, _| {
            m.change_box(b.id, |b| b.stop_moving(t))
        });
        self.inner.box_area.queue_draw();
    }
}
