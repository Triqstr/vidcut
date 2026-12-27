//! Titles: the window for typing one and picking its effect, and placing it
//! on the preview (drag to move, drag the corner to resize).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib, pango};

use super::VidCutWindow;
use crate::model::{Ns, SECOND, format_time};
use crate::titles::{self, Area, Effect, MAX_SIZE, MIN_SIZE, Title};

/// How close (in screen pixels) to a title's bottom-right corner counts as
/// grabbing the corner.
const CORNER: f64 = 14.0;
/// Closer than this to the middle of the picture (as a fraction of it), a
/// dragged title jumps to the middle.
const SNAP: f64 = 0.015;

/// A title being dragged on the preview: how it was, and how it is now.
#[derive(Clone)]
pub(crate) struct TitleDrag {
    from: Title,
    now: Title,
    resize: bool,
    /// Where it was grabbed.
    at: (f64, f64),
    /// It was selected already: a plain click then picks the title under it.
    again: bool,
}

/// Two clicks closer together than this can be a double-click.
const DOUBLE_CLICK: std::time::Duration = std::time::Duration::from_millis(450);

/// A title's words in quotes, shortened, for messages.
fn name(t: &Title) -> String {
    let words = t.label();
    if words.chars().count() > 30 {
        format!(
            "“{}…”",
            words.chars().take(29).collect::<String>().trim_end()
        )
    } else {
        format!("“{words}”")
    }
}

/// Where a title goes when it is dragged by (dx, dy), as fractions of the
/// picture: anywhere on it, catching on the middle. Rolling credits only go
/// sideways, because they travel the whole height.
fn dragged_to(from: &Title, dx: f64, dy: f64) -> (f64, f64) {
    let snap = |v: f64| if (v - 0.5).abs() < SNAP { 0.5 } else { v };
    let y = if from.effect == Effect::Credits {
        0.5
    } else {
        snap((from.y + dy).clamp(0.0, 1.0))
    };
    (snap((from.x + dx).clamp(0.0, 1.0)), y)
}

/// A title while it is being dragged: standing still, with lines through the
/// middle of the picture while it sits on it.
fn draw_dragged(cr: &gtk::cairo::Context, title: &Title, w: f64, h: f64) {
    cr.set_source_rgba(0.3, 0.65, 1.0, 0.9);
    cr.set_line_width(1.0);
    if title.x == 0.5 {
        cr.move_to(w / 2.0, 0.0);
        cr.line_to(w / 2.0, h);
    }
    if title.y == 0.5 && title.effect != Effect::Credits {
        cr.move_to(0.0, h / 2.0);
        cr.line_to(w, h / 2.0);
    }
    cr.stroke().ok();
    let still = Title {
        effect: Effect::Plain,
        ..title.clone()
    };
    titles::draw(cr, &still, w, h, 0).ok();
}

fn colour_of(c: u32) -> gdk::RGBA {
    let part = |s: u32| ((c >> s) & 0xff) as f32 / 255.0;
    gdk::RGBA::new(part(16), part(8), part(0), 1.0)
}

impl VidCutWindow {
    /// The title (as it is being dragged, if it is) with its text's place in
    /// the preview, for each title showing at the red line.
    fn titles_on_preview(&self, width: f64, height: f64) -> Vec<(Title, Area)> {
        let Some((left, top, w, h)) = self.video_rect(width, height) else {
            return Vec::new();
        };
        let (Ok(model), Ok(view)) = (self.inner.model.try_borrow(), self.inner.view.try_borrow())
        else {
            return Vec::new();
        };
        model
            .titles()
            .iter()
            .filter(|t| t.shows_at(view.playhead))
            .map(|t| match &view.title_drag {
                Some(d) if d.now.id == t.id => d.now.clone(),
                _ => t.clone(),
            })
            .map(|t| {
                let a = titles::text_area(&t, w, h);
                (
                    t,
                    Area {
                        x: a.x + left,
                        y: a.y + top,
                        ..a
                    },
                )
            })
            .collect()
    }

    /// Outlines the selected title, and shows one being dragged in its new
    /// place (the video itself follows when it is let go).
    pub(super) fn draw_titles(&self, cr: &gtk::cairo::Context, width: f64, height: f64) {
        let (selected, dragging) = match self.inner.view.try_borrow() {
            Ok(v) => (v.title_sel, v.title_drag.is_some()),
            Err(_) => return,
        };
        if self.inner.playing.get() && !dragging {
            return;
        }
        let Some((left, top, w, h)) = self.video_rect(width, height) else {
            return;
        };
        for (title, a) in self.titles_on_preview(width, height) {
            if selected != Some(title.id) {
                continue;
            }
            if dragging {
                cr.save().ok();
                cr.rectangle(left, top, w, h);
                cr.clip();
                cr.translate(left, top);
                draw_dragged(cr, &title, w, h);
                cr.restore().ok();
            }
            for (shade, line) in [(0.0, 3.0), (1.0, 1.0)] {
                cr.set_source_rgb(shade, shade, shade);
                cr.set_line_width(line);
                cr.rectangle(a.x - 4.0, a.y - 1.0, a.w + 8.0, a.h + 2.0);
                cr.stroke().ok();
            }
            cr.rectangle(a.x + a.w - 6.0, a.y + a.h - 9.0, 10.0, 10.0);
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.fill_preserve().ok();
            cr.set_source_rgb(0.0, 0.0, 0.0);
            cr.set_line_width(1.0);
            cr.stroke().ok();
        }
    }

    /// The title under (x, y) on the preview, and whether it is its corner:
    /// the selected one if it is there, otherwise the topmost.
    pub(super) fn title_at(&self, x: f64, y: f64) -> Option<(Title, bool)> {
        let selected = self.inner.view.try_borrow().ok()?.title_sel;
        let mut found = self.titles_under(x, y);
        let i = found
            .iter()
            .position(|(t, _)| selected == Some(t.id))
            .unwrap_or(0);
        (i < found.len()).then(|| found.swap_remove(i))
    }

    /// Every title under (x, y) on the preview, topmost first.
    fn titles_under(&self, x: f64, y: f64) -> Vec<(Title, bool)> {
        let area = &self.inner.box_area;
        let selected = self.inner.view.try_borrow().ok().and_then(|v| v.title_sel);
        self.titles_on_preview(area.width() as f64, area.height() as f64)
            .into_iter()
            .rev()
            .filter_map(|(t, a)| {
                let corner = selected == Some(t.id)
                    && (x - (a.x + a.w)).abs() <= CORNER
                    && (y - (a.y + a.h)).abs() <= CORNER;
                let inside = x >= a.x && x <= a.x + a.w && y >= a.y && y <= a.y + a.h;
                (inside || corner).then_some((t, corner))
            })
            .collect()
    }

    /// The selected title's words in quotes, shortened, for messages.
    pub(super) fn selected_title_name(&self) -> String {
        self.selected_title().map_or(String::new(), |t| name(&t))
    }

    /// Double-click on the picture: change the title there. When its first
    /// click moved on to the title underneath, the one before it is meant.
    pub(super) fn title_double_click(&self, x: f64, y: f64) {
        if self.title_at(x, y).is_none() {
            return;
        }
        let before = self.inner.view.borrow_mut().title_before.take();
        if let Some(id) = before
            && self.inner.model.borrow().title(id).is_some()
        {
            self.select_title(id);
        }
        self.edit_title();
    }

    /// Returns false when there is no title at (x, y).
    pub(super) fn title_drag_begin(&self, x: f64, y: f64) -> bool {
        let hit = self.title_at(x, y);
        let found = hit.is_some();
        let under = self.titles_under(x, y).len();
        {
            let mut view = self.inner.view.borrow_mut();
            let now = std::time::Instant::now();
            let quick = view
                .title_click
                .replace(now)
                .is_some_and(|t| now - t < DOUBLE_CLICK);
            if !quick {
                view.title_before = None;
            }
            let again = !quick
                && hit
                    .as_ref()
                    .is_some_and(|(t, _)| view.title_sel == Some(t.id));
            view.title_sel = hit.as_ref().map(|(t, _)| t.id);
            view.title_drag = hit.map(|(t, resize)| TitleDrag {
                from: t.clone(),
                now: t,
                resize,
                at: (x, y),
                again,
            });
            if found {
                view.box_sel = None;
                view.selection.clear();
                view.gap = None;
            }
        }
        if found {
            let more = if under > 1 {
                " Click again for the title underneath."
            } else {
                ""
            };
            self.set_status(&format!(
                "Title {} selected.{more} Delete removes it. Drag it to place it, drag its \
                 corner to change its size, double-click it to change it.",
                self.selected_title_name()
            ));
        }
        found
    }

    /// Returns false when no title is being dragged.
    pub(super) fn title_drag_update(&self, dx: f64, dy: f64) -> bool {
        let area = &self.inner.box_area;
        let rect = self.video_rect(area.width() as f64, area.height() as f64);
        let mut view = self.inner.view.borrow_mut();
        let (Some(drag), Some((_, _, w, h))) = (view.title_drag.as_mut(), rect) else {
            return false;
        };
        // Ignore tiny wobbles of a plain click.
        if drag.now == drag.from && dx.hypot(dy) < 3.0 {
            return true;
        }
        let from = &drag.from;
        if drag.resize {
            // The corner follows the pointer: the text grows from its middle.
            let a = titles::text_area(from, w, h);
            let half = (a.w / 2.0).hypot(a.h / 2.0).max(1.0);
            let new = (a.w / 2.0 + dx).max(0.0).hypot((a.h / 2.0 + dy).max(0.0));
            drag.now.size = (from.size * new / half).clamp(MIN_SIZE, MAX_SIZE);
        } else {
            (drag.now.x, drag.now.y) = dragged_to(from, dx / w, dy / h);
        }
        drop(view);
        area.queue_draw();
        true
    }

    pub(super) fn title_drag_end(&self) -> bool {
        let Some(drag) = self.inner.view.borrow_mut().title_drag.take() else {
            return false;
        };
        if drag.now != drag.from {
            let TitleDrag { now, .. } = drag;
            self.run_edit("Title placed. Press Space to watch it.", |m, _| {
                m.change_title(now.id, |t| {
                    (t.x, t.y, t.size) = (now.x, now.y, now.size);
                })
            });
        } else if drag.again && !drag.resize {
            // A plain click on the selected title: take the one under it.
            let under = self.titles_under(drag.at.0, drag.at.1);
            let here = under.iter().position(|(t, _)| t.id == drag.now.id);
            if let Some(i) = here
                && under.len() > 1
            {
                let next = under[(i + 1) % under.len()].0.id;
                self.select_title(next);
                self.inner.view.borrow_mut().title_before = Some(drag.now.id);
                self.set_status(&format!(
                    "Title {} selected. Click again for the next one here. Delete removes it.",
                    self.selected_title_name()
                ));
            }
        }
        self.inner.box_area.queue_draw();
        true
    }

    /// Selects a title (and nothing else).
    pub(super) fn select_title(&self, id: u64) {
        {
            let mut view = self.inner.view.borrow_mut();
            view.title_sel = Some(id);
            view.box_sel = None;
            view.selection.clear();
            view.gap = None;
        }
        self.update_actions();
        self.inner.area.queue_draw();
        self.inner.box_area.queue_draw();
    }

    fn selected_title(&self) -> Option<Title> {
        let id = self.inner.view.borrow().title_sel?;
        self.inner.model.borrow().title(id).cloned()
    }

    pub(super) fn add_title(&self) {
        let title = {
            let model = self.inner.model.borrow();
            if !model.sources.iter().any(|s| s.has_video) || model.is_empty() {
                drop(model);
                self.set_status("Import a video or picture first: titles go over the picture.");
                return;
            }
            let view = self.inner.view.borrow();
            // It looks like the last title made, so a set of titles matches.
            let like = model.titles().iter().max_by_key(|t| t.id).cloned();
            let duration = like.as_ref().map_or(titles::DEFAULT_LEN, |t| t.duration);
            // At the red line, or where a range is marked. At the very end
            // of the video, early enough to be seen.
            let last = model.duration().saturating_sub(SECOND);
            let (start, duration) = match view.marked_range() {
                Some((a, b)) if b - a >= titles::MIN_TITLE => (a, b - a),
                _ if view.playhead <= last => (view.playhead, duration),
                _ => (model.duration().saturating_sub(duration), duration),
            };
            let mut title = Title {
                id: 0,
                text: String::new(),
                start,
                duration,
                ..like.unwrap_or_default()
            };
            // Not on top of a title that shows at the same time, if there is room.
            let taken: Vec<f64> = model
                .titles()
                .iter()
                .filter(|t| t.start < title.end() && title.start < t.end())
                .map(|t| t.y)
                .collect();
            let free = |y: f64| taken.iter().all(|t| (t - y).abs() > 0.2);
            if !free(title.y)
                && let Some(y) = [0.5, 0.8, 0.2].into_iter().find(|&y| free(y))
            {
                title.y = y;
            }
            title
        };
        self.title_window(title);
    }

    pub(super) fn edit_title(&self) {
        match self.selected_title() {
            Some(t) => self.title_window(t),
            None => self.set_status("Click a title first, in the Titles track or on the picture."),
        }
    }

    pub(super) fn delete_title(&self) {
        let Some(t) = self.selected_title() else {
            self.set_status("Click a title first, in the Titles track or on the picture.");
            return;
        };
        self.run_edit(
            &format!("Title {} deleted. Ctrl+Z brings it back.", name(&t)),
            |m, _| m.delete_title(t.id),
        );
    }

    /// Nudges the selected title; false when no title is selected.
    pub(super) fn nudge_title(&self, delta: i64) -> bool {
        let Some(t) = self.selected_title() else {
            return false;
        };
        self.run_edit("Title moved.", |m, _| m.move_title(t.id, delta));
        self.say_title_start(t.id);
        true
    }

    pub(super) fn title_to_playhead(&self) -> bool {
        let Some(t) = self.selected_title() else {
            return false;
        };
        let to = self.inner.view.borrow().playhead as i64;
        self.run_edit("Title moved.", |m, _| {
            m.move_title(t.id, to - t.start as i64)
        });
        self.say_title_start(t.id);
        true
    }

    pub(super) fn say_title_start(&self, id: u64) {
        let start = self.inner.model.borrow().title(id).map(|t| t.start);
        if let Some(t) = start {
            self.set_status(&format!("The title now starts at {}.", format_time(t)));
        }
    }

    /// The window for a new title (id 0) or an existing one.
    fn title_window(&self, title: Title) {
        let new = title.id == 0;
        let format = self.inner.engine.borrow().format();
        let (vw, vh) = format.map_or((1920.0, 1080.0), |f| {
            (f.width.max(2) as f64, f.height.max(2) as f64)
        });
        let state = Rc::new(RefCell::new(title));

        // The picture behind the text is the one at the red line, unless a
        // title is already in it.
        let backdrop = {
            let model = self.inner.model.borrow();
            let t = self.inner.view.borrow().playhead;
            if model.titles().iter().any(|o| o.shows_at(t)) {
                None
            } else {
                self.inner.picture.paintable().map(|p| p.current_image())
            }
        };

        // Preview: plays the title over and over.
        let preview = gtk::DrawingArea::new();
        let pw = 480.0f64.min(300.0 * vw / vh);
        preview.set_content_width(pw as i32);
        preview.set_content_height((pw * vh / vw) as i32);
        preview.set_halign(gtk::Align::Center);
        let clock = Rc::new(Cell::new(0i64));
        let began = Rc::new(Cell::new(0i64));
        // Dragging anywhere on the picture places the title.
        let dragging = Rc::new(Cell::new(false));
        let grabbed: Rc<RefCell<Option<Title>>> = Rc::default();
        let drag = gtk::GestureDrag::new();
        let (s, g) = (state.clone(), grabbed.clone());
        drag.connect_drag_begin(move |_, _, _| {
            *g.borrow_mut() = Some(s.borrow().clone());
        });
        let (s, g, held) = (state.clone(), grabbed.clone(), dragging.clone());
        let area = preview.downgrade();
        drag.connect_drag_update(move |_, dx, dy| {
            let (Some(from), Some(area)) = (g.borrow().clone(), area.upgrade()) else {
                return;
            };
            // Ignore tiny wobbles of a plain click.
            if !held.get() && dx.hypot(dy) < 3.0 {
                return;
            }
            held.set(true);
            let (w, h) = (area.width().max(1) as f64, area.height().max(1) as f64);
            let (x, y) = dragged_to(&from, dx / w, dy / h);
            {
                let mut t = s.borrow_mut();
                (t.x, t.y) = (x, y);
            }
            area.queue_draw();
        });
        let (g, held, again) = (grabbed, dragging.clone(), began.clone());
        drag.connect_drag_end(move |_, _, _| {
            *g.borrow_mut() = None;
            // Play the effect from the start in its new place.
            if held.replace(false) {
                again.set(0);
            }
        });
        preview.add_controller(drag);
        preview.set_cursor_from_name(Some("grab"));
        let held = dragging;

        let restart = began.clone();
        let (s, c, b) = (state.clone(), clock.clone(), began.clone());
        let dark = backdrop.is_none();
        preview.set_draw_func(move |_, cr, w, h| {
            if dark {
                let g = gtk::cairo::LinearGradient::new(0.0, 0.0, w as f64, h as f64);
                g.add_color_stop_rgb(0.0, 0.20, 0.27, 0.36);
                g.add_color_stop_rgb(1.0, 0.42, 0.36, 0.33);
                cr.set_source(&g).ok();
                cr.paint().ok();
            }
            let title = s.borrow();
            let title = if title.text.trim().is_empty() {
                Title {
                    text: "Your title".into(),
                    ..title.clone()
                }
            } else {
                title.clone()
            };
            if held.get() {
                draw_dragged(cr, &title, w as f64, h as f64);
                return;
            }
            // A short rest between rounds.
            let round = title.duration + SECOND / 2;
            let t = ((c.get() - b.get()).max(0) as Ns * 1000) % round;
            titles::draw(cr, &title, w as f64, h as f64, t).ok();
        });
        preview.add_tick_callback(move |area, frame| {
            if began.get() == 0 {
                began.set(frame.frame_time());
            }
            clock.set(frame.frame_time());
            area.queue_draw();
            glib::ControlFlow::Continue
        });
        let frame = gtk::Overlay::new();
        let behind = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Fill)
            .can_shrink(true)
            .build();
        behind.set_paintable(backdrop.as_ref());
        // The preview decides the size; the picture fills it.
        let back = gtk::Overlay::new();
        let size = gtk::Box::new(gtk::Orientation::Vertical, 0);
        size.set_size_request(pw as i32, (pw * vh / vw) as i32);
        back.set_child(Some(&size));
        back.add_overlay(&behind);
        frame.set_child(Some(&back));
        frame.add_overlay(&preview);
        frame.set_halign(gtk::Align::Center);
        frame.set_overflow(gtk::Overflow::Hidden);

        // The words.
        let text = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .accepts_tab(false)
            .top_margin(6)
            .bottom_margin(6)
            .left_margin(8)
            .right_margin(8)
            .build();
        text.buffer().set_text(&state.borrow().text);
        let text_scroll = gtk::ScrolledWindow::builder()
            .child(&text)
            .has_frame(true)
            .min_content_height(64)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();

        // The effects.
        let list = gtk::ListBox::new();
        list.add_css_class("navigation-sidebar");
        for e in Effect::ALL {
            let (name, what) = e.about();
            let row = gtk::Box::new(gtk::Orientation::Vertical, 0);
            row.append(&gtk::Label::builder().label(name).xalign(0.0).build());
            row.append(
                &gtk::Label::builder()
                    .label(what)
                    .xalign(0.0)
                    .css_classes(["dim-label", "caption"])
                    .build(),
            );
            list.append(&row);
        }
        let at = Effect::ALL
            .iter()
            .position(|&e| e == state.borrow().effect)
            .unwrap_or(0);
        list.select_row(list.row_at_index(at as i32).as_ref());
        let list_scroll = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .has_frame(true)
            .vexpand(true)
            .build();

        // Font, size, colour, length.
        let font = gtk::FontDialogButton::builder()
            .dialog(&gtk::FontDialog::builder().title("Title font").build())
            .level(gtk::FontLevel::Face)
            .use_font(true)
            .build();
        font.set_font_desc(&pango::FontDescription::from_string(&state.borrow().font));
        let size = gtk::Scale::with_range(
            gtk::Orientation::Horizontal,
            MIN_SIZE * 100.0,
            MAX_SIZE * 100.0,
            1.0,
        );
        size.set_value(state.borrow().size * 100.0);
        size.set_hexpand(true);
        let colour = gtk::ColorDialogButton::builder()
            .dialog(
                &gtk::ColorDialog::builder()
                    .title("Title colour")
                    .with_alpha(false)
                    .build(),
            )
            .rgba(&colour_of(state.borrow().color))
            .build();
        let edge = gtk::CheckButton::with_label("Dark edge");
        edge.set_tooltip_text(Some("Makes the letters easy to read on any picture"));
        edge.set_active(state.borrow().edge);
        let length = gtk::SpinButton::with_range(0.5, 600.0, 0.5);
        length.set_digits(1);
        length.set_value(state.borrow().duration as f64 / SECOND as f64);

        // Every change shows in the preview; choices that alter the movement
        // start it again.
        let s = state.clone();
        let save = gtk::Button::with_label(if new { "Add title" } else { "Save changes" });
        save.add_css_class("suggested-action");
        save.set_sensitive(!s.borrow().text.trim().is_empty());
        let sv = save.clone();
        text.buffer().connect_changed(move |buf| {
            let (from, to) = buf.bounds();
            let words = buf.text(&from, &to, false).to_string();
            sv.set_sensitive(!words.trim().is_empty());
            s.borrow_mut().text = words;
        });
        let s = state.clone();
        let offered = Cell::new(0xffffff);
        let pick = colour.clone();
        list.connect_row_selected(move |_, row| {
            if let Some(&e) = row.and_then(|r| Effect::ALL.get(r.index() as usize)) {
                s.borrow_mut().effect = e;
                restart.set(0);
                // Neon and Shine need a colour to look their best: offer one
                // in place of plain white, and take it back afterwards.
                let now = s.borrow().color;
                if now == offered.get() {
                    let better = match e {
                        Effect::Neon => 0xff2d95,
                        Effect::Shine => 0xffc83c,
                        _ => 0xffffff,
                    };
                    offered.set(better);
                    pick.set_rgba(&colour_of(better));
                }
            }
        });
        let s = state.clone();
        font.connect_font_desc_notify(move |f| {
            if let Some(mut d) = f.font_desc() {
                d.unset_fields(pango::FontMask::SIZE);
                s.borrow_mut().font = d.to_string();
            }
        });
        let s = state.clone();
        size.connect_value_changed(move |v| s.borrow_mut().size = v.value() / 100.0);
        let s = state.clone();
        colour.connect_rgba_notify(move |v| {
            let c = v.rgba();
            let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
            s.borrow_mut().color = (byte(c.red()) << 16) | (byte(c.green()) << 8) | byte(c.blue());
        });
        let s = state.clone();
        edge.connect_toggled(move |v| s.borrow_mut().edge = v.is_active());
        let s = state.clone();
        length.connect_value_changed(move |v| {
            s.borrow_mut().duration = (v.value() * SECOND as f64).round() as Ns;
        });

        let label = |t: &str| gtk::Label::builder().label(t).xalign(0.0).build();
        let options = gtk::Grid::builder()
            .column_spacing(10)
            .row_spacing(8)
            .build();
        options.attach(&label("Font"), 0, 0, 1, 1);
        options.attach(&font, 1, 0, 3, 1);
        options.attach(&label("Size"), 0, 1, 1, 1);
        options.attach(&size, 1, 1, 3, 1);
        options.attach(&label("Colour"), 0, 2, 1, 1);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.append(&colour);
        row.append(&edge);
        options.attach(&row, 1, 2, 1, 1);
        options.attach(&label("Seconds"), 2, 2, 1, 1);
        options.attach(&length, 3, 2, 1, 1);

        let left = gtk::Box::new(gtk::Orientation::Vertical, 6);
        left.append(&label("Effect"));
        left.append(&list_scroll);
        left.set_size_request(270, -1);
        let right = gtk::Box::new(gtk::Orientation::Vertical, 6);
        right.set_hexpand(true);
        right.append(&label("Your text (Enter starts a new line)"));
        right.append(&text_scroll);
        right.append(&frame);
        right.append(&options);
        let columns = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        columns.append(&left);
        columns.append(&right);

        let cancel = gtk::Button::with_label("Cancel");
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let tip = gtk::Label::builder()
            .label("Drag the title on the small picture to place it.")
            .css_classes(["dim-label"])
            .hexpand(true)
            .xalign(0.0)
            .build();
        buttons.append(&tip);
        buttons.append(&cancel);
        buttons.append(&save);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.set_margin_top(14);
        content.set_margin_bottom(14);
        content.set_margin_start(14);
        content.set_margin_end(14);
        content.append(&columns);
        content.append(&buttons);
        let dialog = gtk::Window::builder()
            .title(if new { "Add a title" } else { "Change title" })
            .transient_for(&self.inner.window)
            .modal(true)
            .child(&content)
            .build();
        let d = dialog.clone();
        cancel.connect_clicked(move |_| d.close());
        let esc = gtk::EventControllerKey::new();
        let d = dialog.downgrade();
        esc.connect_key_pressed(move |_, key, _, _| match d.upgrade() {
            Some(d) if key == gdk::Key::Escape => {
                d.close();
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        dialog.add_controller(esc);
        let w = self.weak();
        let d = dialog.downgrade();
        save.connect_clicked(move |_| {
            let title = state.borrow().clone();
            if let Some(d) = d.upgrade() {
                d.close();
            }
            if let Some(this) = Self::from_weak(&w) {
                this.keep_title(title);
            }
        });
        dialog.present();
        text.grab_focus();
    }

    /// Puts a title from the title window into the edit.
    fn keep_title(&self, title: Title) {
        let mut id = title.id;
        if id != 0 && self.inner.model.borrow().title(id) == Some(&title) {
            return; // nothing changed
        }
        let done = "Title ready. Drag it on the picture to place it; drag it in the Titles track \
                    to change when it shows. Press Space to watch it.";
        let saved = self.run_edit(done, |m, _| {
            if id == 0 {
                id = m.add_title(title.clone())?;
                Ok(())
            } else {
                m.change_title(id, |t| {
                    *t = Title {
                        start: t.start,
                        ..title.clone()
                    }
                })
            }
        });
        if !saved {
            return;
        }
        self.select_title(id);
        // Go to where the title has arrived, so it can be seen and dragged.
        let t = self.inner.model.borrow().title(id).cloned();
        if let Some(t) = t
            && !self.inner.playing.get()
        {
            let end = self.inner.model.borrow().duration();
            self.seek(t.settled_at().min(end.saturating_sub(SECOND / 10)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_can_be_dragged_anywhere_except_credits_up_and_down() {
        for effect in Effect::ALL {
            let t = Title {
                effect,
                ..Default::default()
            };
            let up_down = effect != Effect::Credits;
            for (dx, dy) in [(-0.5, -0.5), (0.5, 0.5), (-0.3, 0.2), (0.9, -0.9)] {
                let (x, y) = dragged_to(&t, dx, dy);
                assert_eq!(x, (0.5f64 + dx).clamp(0.0, 1.0), "{effect:?}");
                let want = if up_down {
                    (0.5f64 + dy).clamp(0.0, 1.0)
                } else {
                    0.5
                };
                assert_eq!(y, want, "{effect:?}");
            }
            // Close to the middle it catches.
            assert_eq!(dragged_to(&t, 0.01, -0.01), (0.5, 0.5));
        }
    }
}
