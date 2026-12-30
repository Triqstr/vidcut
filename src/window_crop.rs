//! Menu ▸ Zoom and crop: a window with a picture from the clip, where you
//! drag a frame around the part that should fill the screen. How frames
//! behave is in `crop.rs`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::cairo;
use gtk::prelude::*;
use gtk::{gio, glib};

use super::VidCutWindow;
use crate::crop::{Shapes, moved};
use crate::engine::{self, Still};
use crate::model::{Clip, Lane, Ns, Rect};

/// How close (in screen pixels) to a corner of the frame counts as grabbing
/// the corner.
const CORNER: f64 = 16.0;
/// The biggest the picture is shown.
const VIEW: (f64, f64) = (860.0, 500.0);

/// What a drag on the picture does.
#[derive(Clone, Copy)]
enum Drag {
    /// Draws a frame, from this corner of it.
    Draw((f64, f64)),
    /// Moves the frame, which was here.
    Move(Rect),
}

/// What the window shows.
struct View {
    /// The picture; None while it is being read.
    still: Option<cairo::ImageSurface>,
    shapes: Shapes,
    /// None: the whole picture.
    frame: Option<Rect>,
    drag: Option<Drag>,
}

fn corners(r: Rect) -> [(f64, f64); 4] {
    let (x, y) = (r.x + r.w, r.y + r.h);
    [(r.x, r.y), (x, r.y), (r.x, y), (x, y)]
}

/// What a drag from (x, y) would do, on a picture shown w x h big. With it,
/// the mouse pointer to show.
fn grab(frame: Option<Rect>, x: f64, y: f64, w: f64, h: f64) -> (Drag, &'static str) {
    let at = (x / w, y / h);
    let Some(r) = frame else {
        return (Drag::Draw(at), "crosshair");
    };
    let all = corners(r);
    let near = |c: &(f64, f64)| (c.0 * w - x).abs().max((c.1 * h - y).abs());
    let i = (0..4)
        .min_by(|&a, &b| near(&all[a]).total_cmp(&near(&all[b])))
        .unwrap_or(0);
    if near(&all[i]) <= CORNER {
        // The corner across from it stays put.
        let cursor = ["nwse-resize", "nesw-resize"][usize::from(i == 1 || i == 2)];
        return (Drag::Draw(all[3 - i]), cursor);
    }
    let inside = at.0 >= r.x && at.0 <= r.x + r.w && at.1 >= r.y && at.1 <= r.y + r.h;
    if inside {
        (Drag::Move(r), "grab")
    } else {
        (Drag::Draw(at), "crosshair")
    }
}

fn surface(still: Still) -> Option<cairo::ImageSurface> {
    cairo::ImageSurface::create_for_data(
        still.data,
        cairo::Format::Rgb24,
        still.width,
        still.height,
        still.stride,
    )
    .ok()
}

fn draw(cr: &cairo::Context, view: &View, w: f64, h: f64) {
    let Some(still) = &view.still else {
        return;
    };
    cr.save().ok();
    cr.scale(w / still.width() as f64, h / still.height() as f64);
    if cr.set_source_surface(still, 0.0, 0.0).is_ok() {
        cr.paint().ok();
    }
    cr.restore().ok();
    let Some(r) = view.frame else {
        return;
    };
    let (x, y, fw, fh) = (r.x * w, r.y * h, r.w * w, r.h * h);
    // Dark where the picture will not be seen.
    cr.set_fill_rule(cairo::FillRule::EvenOdd);
    cr.rectangle(0.0, 0.0, w, h);
    cr.rectangle(x, y, fw, fh);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.65);
    cr.fill().ok();
    // White over black, so the frame shows on any picture.
    for (shade, line) in [(0.0, 4.0), (1.0, 2.0)] {
        cr.set_source_rgb(shade, shade, shade);
        cr.set_line_width(line);
        cr.rectangle(x, y, fw, fh);
        cr.stroke().ok();
    }
    for (cx, cy) in corners(r) {
        cr.rectangle(cx * w - 6.0, cy * h - 6.0, 12.0, 12.0);
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.fill_preserve().ok();
        cr.set_source_rgb(0.0, 0.0, 0.0);
        cr.set_line_width(1.0);
        cr.stroke().ok();
    }
}

/// The biggest size that fits `VIEW`, for a picture of this shape.
fn shown_size(shape: f64) -> (i32, i32) {
    let w = VIEW.0.min(VIEW.1 * shape);
    (w.round() as i32, (w / shape).round() as i32)
}

impl VidCutWindow {
    /// The videos and pictures to zoom: the selected ones, or else the one
    /// under the red line. The one to show in the window comes first.
    fn clips_to_crop(&self) -> Vec<Clip> {
        let model = self.inner.model.borrow();
        let view = self.inner.view.borrow();
        let under = |c: &Clip| c.start <= view.playhead && view.playhead < c.end();
        let pictures = || model.clips().iter().filter(|c| c.lane == Lane::Video);
        let mut clips: Vec<Clip> = if view.selection.is_empty() {
            pictures().filter(|c| under(c)).cloned().collect()
        } else {
            pictures()
                .filter(|c| view.selection.contains(&c.id))
                .cloned()
                .collect()
        };
        clips.sort_by_key(|c| !under(c));
        clips
    }

    pub(super) fn choose_crop(&self) {
        let clips = self.clips_to_crop();
        let Some(clip) = clips.first() else {
            self.set_status("Click a video or picture on the Video track first.");
            return;
        };
        let Some(format) = self.inner.engine.borrow().format() else {
            return;
        };
        // Stop at the picture that the window will show.
        if self.inner.playing.get() {
            self.toggle_play();
        }
        let ids: Vec<u64> = clips.iter().map(|c| c.id).collect();
        let (uri, at, size) = {
            let model = self.inner.model.borrow();
            let source = &model.sources[clip.source];
            let t = self.inner.view.borrow().playhead;
            // The picture at the red line, or else from the clip's middle.
            let into: Ns = if (clip.start..clip.end()).contains(&t) {
                t - clip.start
            } else {
                clip.duration / 2
            };
            let at = if source.image {
                0
            } else if let Some(at) = clip.freeze {
                at
            } else {
                clip.inpoint + clip.source_offset(into)
            };
            (source.uri.clone(), at, source.video.unwrap_or(format))
        };
        let screen = engine::even_size(format);
        let view = Rc::new(RefCell::new(View {
            still: None,
            shapes: Shapes {
                picture: size.width.max(1) as f64 / size.height.max(1) as f64,
                screen: screen.0 as f64 / screen.1 as f64,
            },
            frame: clip.crop,
            drag: None,
        }));

        let about = gtk::Label::builder()
            .label(if ids.len() > 1 {
                format!(
                    "Drag a frame around the part that should fill the screen. \
                     All {} selected clips get this frame.",
                    ids.len()
                )
            } else {
                "Drag a frame around the part that should fill the screen.".into()
            })
            .xalign(0.0)
            .wrap(true)
            .build();
        let area = gtk::DrawingArea::new();
        let (w, h) = shown_size(view.borrow().shapes.picture);
        area.set_content_width(w);
        area.set_content_height(h);
        area.set_halign(gtk::Align::Center);
        area.set_valign(gtk::Align::Center);
        let wait = gtk::Label::builder()
            .label("Reading the picture…")
            .can_target(false)
            .build();
        let picture = gtk::Overlay::new();
        picture.set_child(Some(&area));
        picture.add_overlay(&wait);
        let note = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .wrap(true)
            // Always as wide, so the window doesn't jump while you drag.
            .width_chars(40)
            .max_width_chars(40)
            .build();
        let whole = gtk::Button::with_label("Show whole picture");
        let cancel = gtk::Button::with_label("Cancel");
        let apply = gtk::Button::with_label("Apply");
        apply.add_css_class("suggested-action");
        apply.set_sensitive(false);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        for b in [&whole, &cancel, &apply] {
            b.set_valign(gtk::Align::Center);
        }
        buttons.append(&note);
        buttons.append(&whole);
        buttons.append(&cancel);
        buttons.append(&apply);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.set_margin_top(18);
        content.set_margin_bottom(18);
        content.set_margin_start(18);
        content.set_margin_end(18);
        content.append(&about);
        content.append(&picture);
        content.append(&buttons);
        let dialog = gtk::Window::builder()
            .title("Zoom and crop")
            .transient_for(&self.inner.window)
            .modal(true)
            .resizable(false)
            .child(&content)
            .default_widget(&apply)
            .focus_widget(&apply)
            .build();

        // Shows the frame as it is now.
        let show = {
            let (view, area, note, whole) =
                (view.clone(), area.clone(), note.clone(), whole.clone());
            move || {
                let v = view.borrow();
                whole.set_sensitive(v.frame.is_some());
                note.set_text(&match v.frame {
                    None => "The whole picture shows.".to_string(),
                    Some(r) => {
                        let mut text = format!("Zoom: {:.1}×", v.shapes.zoom(r));
                        // Fewer than half the pixels the screen has. (A
                        // phone's video may be stored on its side, so its
                        // real width comes from its shape.)
                        let pixels = size.width as f64 * size.height as f64;
                        let width = (pixels * v.shapes.picture).sqrt();
                        if r.w * width < screen.0 as f64 * 0.5 {
                            text.push_str(". The picture will look a bit soft.");
                        }
                        text
                    }
                });
                area.queue_draw();
            }
        };
        show();

        let v = view.clone();
        area.set_draw_func(move |_, cr, w, h| draw(cr, &v.borrow(), w as f64, h as f64));
        let size_of = |a: &gtk::DrawingArea| (a.width().max(1) as f64, a.height().max(1) as f64);

        let drag = gtk::GestureDrag::new();
        let (v, a) = (view.clone(), area.clone());
        drag.connect_drag_begin(move |_, x, y| {
            let (w, h) = size_of(&a);
            let mut v = v.borrow_mut();
            v.drag = v.still.is_some().then(|| grab(v.frame, x, y, w, h).0);
        });
        let (v, a, s) = (view.clone(), area.clone(), show.clone());
        let began = Rc::new(Cell::new(false));
        let b = began.clone();
        drag.connect_drag_update(move |g, dx, dy| {
            // Ignore tiny wobbles of a plain click.
            if !b.get() && dx.hypot(dy) < 4.0 {
                return;
            }
            b.set(true);
            let Some((x, y)) = g.start_point() else {
                return;
            };
            let (w, h) = size_of(&a);
            {
                let mut v = v.borrow_mut();
                let frame = match v.drag {
                    Some(Drag::Draw(from)) => v.shapes.drag(from, ((x + dx) / w, (y + dy) / h)),
                    Some(Drag::Move(r)) => moved(r, dx / w, dy / h),
                    None => return,
                };
                v.frame = Some(frame);
            }
            s();
        });
        let v = view.clone();
        drag.connect_drag_end(move |_, _, _| {
            began.set(false);
            v.borrow_mut().drag = None;
        });
        area.add_controller(drag);

        let motion = gtk::EventControllerMotion::new();
        let (v, a) = (view.clone(), area.clone());
        motion.connect_motion(move |_, x, y| {
            let (w, h) = size_of(&a);
            let v = v.borrow();
            if v.drag.is_none() && v.still.is_some() {
                a.set_cursor_from_name(Some(grab(v.frame, x, y, w, h).1));
            }
        });
        area.add_controller(motion);

        let (v, s, a) = (view.clone(), show.clone(), apply.clone());
        whole.connect_clicked(move |_| {
            v.borrow_mut().frame = None;
            s();
            // This button is greyed out now; Enter should apply.
            a.grab_focus();
        });
        let d = dialog.clone();
        cancel.connect_clicked(move |_| d.close());
        let keys = gtk::EventControllerKey::new();
        let d = dialog.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                d.close();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        dialog.add_controller(keys);
        let (w, d, v) = (self.weak(), dialog.clone(), view.clone());
        apply.connect_clicked(move |_| {
            d.close();
            if let Some(this) = Self::from_weak(&w) {
                let (frame, shapes) = (v.borrow().frame, v.borrow().shapes);
                this.set_crop(&ids, frame, shapes);
            }
        });
        dialog.present();

        let d = dialog.downgrade();
        glib::spawn_future_local(async move {
            let read = gio::spawn_blocking(move || engine::still(&uri, at)).await;
            if d.upgrade().is_none_or(|d| !d.is_visible()) {
                return; // closed meanwhile
            }
            let still = match read {
                Ok(Ok(still)) => surface(still),
                _ => None,
            };
            let Some(still) = still else {
                wait.set_text("The editor could not read this picture.");
                return;
            };
            wait.set_visible(false);
            {
                let mut v = view.borrow_mut();
                v.shapes.picture = still.width() as f64 / still.height().max(1) as f64;
                let (w, h) = shown_size(v.shapes.picture);
                area.set_content_width(w);
                area.set_content_height(h);
                v.still = Some(still);
                // The finished video may have another shape now.
                v.frame = v.frame.map(|r| v.shapes.inside(r));
            }
            apply.set_sensitive(true);
            apply.grab_focus();
            show();
        });
    }

    fn set_crop(&self, ids: &[u64], frame: Option<Rect>, shapes: Shapes) {
        // A frame around everything is no frame at all.
        let frame = frame.filter(|r| r.w < 0.995 || r.h < 0.995);
        if !self.run_edit("", |m, _| m.set_crop(ids, frame)) {
            return;
        }
        let covered = {
            let model = self.inner.model.borrow();
            let end = model.duration();
            model.boxes().iter().any(|b| {
                ids.iter()
                    .filter_map(|&id| model.clip(id))
                    .any(|c| b.start < c.end() && c.start < b.end_in(end))
            })
        };
        let mut text = match frame {
            None => "The whole picture shows again.".to_string(),
            Some(r) => format!(
                "That part now fills the screen ({:.1}×). Menu ▸ Zoom and crop… changes it.",
                shapes.zoom(r)
            ),
        };
        if covered {
            text.push_str(
                " Cover boxes don't move along: check that they still hide what they should.",
            );
        }
        self.set_status(&text);
    }
}
