//! Cover boxes on the video preview: add, select, drag to move, drag the
//! corner to resize, change colour, delete.

use gtk::gdk;
use gtk::prelude::*;

use super::VidCutWindow;
use crate::model::CoverBox;

/// How close (in screen pixels) to a box's bottom-right corner counts as
/// grabbing the corner.
const CORNER: f64 = 14.0;

/// What a drag on the preview is doing.
#[derive(Clone, Copy)]
pub(crate) enum BoxDrag {
    Move(CoverBox),
    Resize(CoverBox),
}

impl VidCutWindow {
    pub(super) fn connect_boxes(&self) {
        let area = &self.inner.box_area;
        let w = self.weak();
        area.set_draw_func(move |_, cr, width, height| {
            if let Some(this) = Self::from_weak(&w) {
                this.draw_boxes(cr, width as f64, height as f64);
            }
        });

        let drag = gtk::GestureDrag::new();
        let w = self.weak();
        drag.connect_drag_begin(move |g, x, y| {
            let Some(this) = Self::from_weak(&w) else {
                return;
            };
            if !this.box_drag_begin(x, y) {
                // Not on a box: let clicks on the picture do nothing else.
                g.set_state(gtk::EventSequenceState::Denied);
            }
        });
        let w = self.weak();
        drag.connect_drag_update(move |_, dx, dy| {
            if let Some(this) = Self::from_weak(&w) {
                this.box_drag_update(dx, dy);
            }
        });
        let w = self.weak();
        drag.connect_drag_end(move |_, _, _| {
            if let Some(this) = Self::from_weak(&w) {
                this.box_drag_end();
            }
        });
        area.add_controller(drag);

        // Cursor: arrows on a selected box's corner, a hand over boxes.
        let motion = gtk::EventControllerMotion::new();
        let w = self.weak();
        motion.connect_motion(move |_, x, y| {
            let Some(this) = Self::from_weak(&w) else {
                return;
            };
            let cursor = match this.box_at(x, y) {
                Some((_, true)) => "nwse-resize",
                Some((_, false)) => "grab",
                None => "default",
            };
            this.inner.box_area.set_cursor_from_name(Some(cursor));
        });
        area.add_controller(motion);
    }

    /// Where the video sits inside the preview: (left, top, width, height).
    fn video_rect(&self, width: f64, height: f64) -> Option<(f64, f64, f64, f64)> {
        // The engine is busy (borrowed) while it updates: draw nothing then.
        let f = self.inner.engine.try_borrow().ok()?.format()?;
        let (fw, fh) = (f.width.max(1) as f64, f.height.max(1) as f64);
        let scale = (width / fw).min(height / fh);
        let (w, h) = (fw * scale, fh * scale);
        Some(((width - w) / 2.0, (height - h) / 2.0, w, h))
    }

    /// Boxes that show at the red line, the dragged one as it is being dragged.
    fn visible_boxes(&self) -> Vec<CoverBox> {
        let (Ok(model), Ok(view)) = (self.inner.model.try_borrow(), self.inner.view.try_borrow())
        else {
            return Vec::new();
        };
        let (t, d) = (view.playhead, model.duration());
        model
            .boxes()
            .iter()
            .filter(|b| b.shows_at(t, d))
            .map(|b| match view.box_drag {
                Some(BoxDrag::Move(n) | BoxDrag::Resize(n)) if n.id == b.id => n,
                _ => *b,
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
            let (x, y, bw, bh) = (left + b.x * w, top + b.y * h, b.w * w, b.h * h);
            // While dragging, the preview still shows the old place: draw
            // the box itself at the new one.
            if dragging && selected == Some(b.id) {
                let c = b.color;
                cr.set_source_rgb(
                    ((c >> 16) & 0xff) as f64 / 255.0,
                    ((c >> 8) & 0xff) as f64 / 255.0,
                    (c & 0xff) as f64 / 255.0,
                );
                cr.rectangle(x, y, bw, bh);
                cr.fill().ok();
            }
            let is_sel = selected == Some(b.id);
            // Outline in white over black so it shows on any colour.
            for (shade, width, dash) in [(0.0, 3.0, false), (1.0, 1.0, !is_sel)] {
                cr.set_source_rgb(shade, shade, shade);
                cr.set_line_width(if is_sel { width + 1.0 } else { width });
                cr.set_dash(if dash { &[4.0, 3.0][..] } else { &[][..] }, 0.0);
                cr.rectangle(x + 0.5, y + 0.5, bw - 1.0, bh - 1.0);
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
    fn box_at(&self, x: f64, y: f64) -> Option<(CoverBox, bool)> {
        let a = &self.inner.box_area;
        let (left, top, w, h) = self.video_rect(a.width() as f64, a.height() as f64)?;
        self.visible_boxes().into_iter().rev().find_map(|b| {
            let (bx, by, bw, bh) = (left + b.x * w, top + b.y * h, b.w * w, b.h * h);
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
                    BoxDrag::Resize(b)
                } else {
                    BoxDrag::Move(b)
                }
            });
            if hit.is_some() {
                // A box and clips are not selected together.
                view.selection.clear();
                view.gap = None;
            }
        }
        if hit.is_some() {
            self.set_status(
                "Box selected. Drag it to move it, drag its corner to resize it. \
                 Menu ▸ Box colour… changes its colour, Delete removes it.",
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
        let Some(&orig) = model.cover_box(match drag {
            BoxDrag::Move(b) | BoxDrag::Resize(b) => b.id,
        }) else {
            return;
        };
        view.box_drag = Some(match drag {
            BoxDrag::Move(_) => BoxDrag::Move(
                CoverBox {
                    x: orig.x + fx,
                    y: orig.y + fy,
                    ..orig
                }
                .clamped(),
            ),
            BoxDrag::Resize(_) => BoxDrag::Resize(
                CoverBox {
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
        let drag = self.inner.view.borrow_mut().box_drag.take();
        let Some(BoxDrag::Move(b) | BoxDrag::Resize(b)) = drag else {
            return;
        };
        let moved = self.inner.model.borrow().cover_box(b.id) != Some(&b);
        if moved {
            self.run_edit("Box changed.", |m, _| m.update_box(b));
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
            start,
            end,
        };
        let mut new_id = None;
        let when = if end.is_some() {
            "It shows during the marked range."
        } else {
            "It shows for the whole video (mark a range with I and O first to limit it)."
        };
        if self.run_edit(
            &format!("Box added. Drag it to move it, drag its corner to resize it. {when}"),
            |m, _| m.add_box(b).map(|id| new_id = Some(id)),
        ) {
            {
                let mut view = self.inner.view.borrow_mut();
                view.box_sel = new_id;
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
        self.inner.model.borrow().cover_box(id).copied()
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
        self.run_edit(done, |m, _| m.update_box(CoverBox { start, end, ..b }));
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
                    m.update_box(CoverBox { color, ..b })
                });
                this.inner.box_area.queue_draw();
            },
        );
    }
}
