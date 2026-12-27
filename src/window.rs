//! The main window: preview, transport, editing toolbar and timeline.

use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

use ges::prelude::*;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::ask::Kind;
use crate::engine::{self, Engine};
use crate::model::{EditResult, Lane, MAX_SPEED, MIN_SPEED, Model, Ns, SECOND, Side, format_time};
use crate::timeline_view::{self as tv, Hit, ViewState};
use crate::volume;

#[path = "window_ask.rs"]
mod ask_window;
#[path = "window_boxes.rs"]
mod boxes;
#[path = "window_crop.rs"]
mod crop_window;
#[path = "window_effects.rs"]
mod effects_menu;
#[path = "window_files.rs"]
mod files;
#[path = "window_freeze.rs"]
mod freeze;
#[path = "window_fullscreen.rs"]
mod full_screen;
#[path = "window_speech.rs"]
mod speech_window;
#[path = "window_titles.rs"]
mod title_window;
#[path = "window_track.rs"]
mod track_window;
#[path = "window_update.rs"]
mod update;
pub(crate) use boxes::BoxDrag;
pub(crate) use title_window::TitleDrag;
pub(crate) use track_window::BoxDraw;

const CSS: &str = "
.preview { background-color: black; }
.status { padding: 2px 8px; }
/* The timeline's scroll bar: big enough to grab easily. */
scrollbar.timeline slider { min-height: 12px; min-width: 48px; }
/* Without a compositor, GTK keeps a frame around a full screen window. */
window.fullscreen { background-color: black; border: none; padding: 0; box-shadow: none; }
.full-note {
  background-color: rgba(0, 0, 0, 0.7);
  color: white;
  border-radius: 8px;
  padding: 8px 16px;
}
";

/// Space under the status line.
const BOTTOM_MARGIN: i32 = 4;

const HINT: &str = "Click a clip to select it (Ctrl+click for more). \
S cuts at the red line, U ungroups sound from video, Delete removes. \
I and O mark a range, X deletes it.";

#[derive(Clone)]
pub struct VidCutWindow {
    inner: Rc<Inner>,
}

struct Inner {
    window: gtk::ApplicationWindow,
    /// The drop-down menu with the commands that have no button.
    menu: gtk::MenuButton,
    engine: RefCell<Engine>,
    model: RefCell<Model>,
    view: RefCell<ViewState>,
    pipeline: ges::Pipeline,
    actions: gio::SimpleActionGroup,
    play_button: gtk::Button,
    time_label: gtk::Label,
    area: gtk::DrawingArea,
    /// The video preview.
    picture: gtk::Picture,
    /// Cover boxes and titles drawn over the video preview.
    box_area: gtk::DrawingArea,
    /// The picture with everything drawn over it.
    preview: gtk::Overlay,
    /// Everything but the preview: hidden in full screen.
    editing_tools: Vec<gtk::Widget>,
    /// Full screen: the time and the keys, shown for a moment.
    note: gtk::Label,
    /// Counts showings of the note, so an old timeout doesn't hide a newer one.
    note_count: Cell<u64>,
    /// Where the mouse was last seen over the preview.
    pointer: Cell<(f64, f64)>,
    scroller: gtk::ScrolledWindow,
    /// Shows only when the timeline is wider than the window.
    scroll_bar: gtk::Scrollbar,
    status: gtk::Label,
    playing: Cell<bool>,
    /// The pipeline has been started (it stays stopped while the project is empty).
    started: Cell<bool>,
    /// Dragging along the ruler: where the drag began.
    scrub_from: Cell<Option<(f64, f64)>>,
    bus_watch: OnceCell<gst::bus::BusWatchGuard>,
    /// After restarting the preview: where to go, and whether to play on.
    pending: Cell<Option<(Ns, bool)>>,
    /// The preview is still getting ready after a seek or an edit. Changing
    /// the timeline then can crash GStreamer, so edits wait for it.
    settling: Cell<bool>,
    /// Counts settles, so an old safety timeout doesn't end a newer one.
    settle_count: Cell<u64>,
    /// An edit is waiting to reach the preview.
    resync: Cell<bool>,
    /// Reading the picture for a freeze frame.
    freezing: Cell<bool>,
    /// Where the project was last saved or opened from.
    project_path: RefCell<Option<PathBuf>>,
    /// Changed since the last save.
    dirty: Cell<bool>,
    /// The user chose to close without saving.
    closing: Cell<bool>,
    /// Counts changes, so only the last one's automatic save runs.
    autosave_count: Cell<u64>,
    /// The export in progress, with its progress window.
    export: RefCell<Option<files::Exporting>>,
    /// A box that is looking where to go, with its progress window.
    tracking: RefCell<Option<track_window::Tracking>>,
}

/// Every action: name, shortcuts, what it does.
pub(crate) type Handler = fn(&VidCutWindow);
const DONATE_URL: &str = "https://ko-fi.com/futureflow";

pub(crate) const ACTIONS: &[(&str, &[&str], Handler)] = &[
    ("donate", &[], |w| w.open_donate_page()),
    ("import", &["<Control>i"], |w| w.choose_files()),
    ("open", &["<Control>o"], |w| w.open()),
    ("save", &["<Control>s"], |w| w.save(false)),
    ("save-as", &["<Control><Shift>s"], |w| w.save(true)),
    ("export", &["<Control>e"], |w| w.export()),
    ("check-updates", &[], |w| w.check_updates()),
    ("play", &["space"], |w| w.toggle_play()),
    ("full-screen", &["F11"], |w| w.toggle_full_screen()),
    ("split", &["s"], |w| w.split()),
    ("ungroup", &["u"], |w| w.ungroup()),
    ("group-clips", &["<Control>g"], |w| w.group_clips()),
    ("volume-ref", &[], |w| w.set_volume_ref()),
    ("match-volume", &[], |w| w.match_volume()),
    ("volume", &["v"], |w| w.choose_volume()),
    ("under-speech", &[], |w| w.choose_under_speech()),
    ("ungroup-clips", &["<Control><Shift>g"], |w| {
        w.ungroup_clips()
    }),
    ("delete", &["Delete", "BackSpace"], |w| w.delete()),
    ("ripple", &["<Shift>Delete", "<Shift>BackSpace"], |w| {
        w.ripple_delete()
    }),
    ("nudge-left", &["comma"], |w| w.nudge_frames(-1)),
    ("nudge-right", &["period"], |w| w.nudge_frames(1)),
    ("nudge-left-big", &["less", "<Shift>comma"], |w| {
        w.nudge_seconds(-1)
    }),
    ("nudge-right-big", &["greater", "<Shift>period"], |w| {
        w.nudge_seconds(1)
    }),
    ("to-playhead", &["p"], |w| w.move_to_playhead()),
    ("speed", &["r"], |w| w.choose_speed()),
    ("mark-in", &["i"], |w| w.mark(true)),
    ("mark-out", &["o"], |w| w.mark(false)),
    ("delete-range", &["x"], |w| w.delete_range()),
    ("close-gaps", &["g"], |w| w.close_all_gaps()),
    ("undo", &["<Control>z"], |w| w.undo(true)),
    ("redo", &["<Control><Shift>z", "<Control>y"], |w| {
        w.undo(false)
    }),
    ("zoom-in", &["plus", "equal", "KP_Add"], |w| w.zoom(1.5)),
    ("zoom-out", &["minus", "KP_Subtract"], |w| w.zoom(1.0 / 1.5)),
    ("zoom-fit", &["0"], |w| w.zoom_fit()),
    ("home", &["Home"], |w| w.seek(0)),
    ("end", &["End"], |w| w.seek_end()),
    ("back", &["Left"], |w| w.step(-1.0)),
    ("forward", &["Right"], |w| w.step(1.0)),
    ("back-small", &["<Shift>Left"], |w| w.step(-0.04)),
    ("forward-small", &["<Shift>Right"], |w| w.step(0.04)),
    ("clear", &["Escape"], |w| w.clear_selection()),
    ("add-box", &["b"], |w| w.add_box()),
    ("cover-follow", &["c"], |w| w.cover_and_follow()),
    ("box-follow", &["<Shift>c"], |w| w.follow_from_here()),
    ("box-round", &[], |w| w.box_round()),
    ("box-colour", &[], |w| w.box_colour()),
    ("box-time", &[], |w| w.box_time()),
    ("delete-box", &[], |w| w.delete_box()),
    ("box-hide", &[], |w| w.box_show(false)),
    ("box-show", &[], |w| w.box_show(true)),
    ("box-still", &[], |w| w.box_still()),
    ("add-title", &["t"], |w| w.add_title()),
    ("edit-title", &[], |w| w.edit_title()),
    ("delete-title", &[], |w| w.delete_title()),
    ("fade-in", &["f"], |w| w.toggle_fade(Side::Start)),
    ("fade-out", &["<Shift>f"], |w| w.toggle_fade(Side::End)),
    ("crop", &["z"], |w| w.choose_crop()),
    ("freeze", &["h"], |w| w.freeze_frame()),
    ("transition-length", &[], |w| w.choose_transition_length()),
    ("ask-claude", &[], |w| w.ask_claude(Kind::Help)),
    ("request-feature", &[], |w| w.ask_claude(Kind::Feature)),
    ("help", &["F1"], |w| {
        crate::help::show(w.inner.window.upcast_ref(), 0)
    }),
];

impl VidCutWindow {
    pub fn new(app: &gtk::Application) -> Self {
        load_css();
        let engine = Engine::new();

        // Playback pipeline. The video goes to a GTK picture through gtk4paintablesink.
        let pipeline = ges::Pipeline::new();
        pipeline
            .set_timeline(engine.timeline())
            .expect("a new pipeline always accepts a timeline");
        let picture = gtk::Picture::builder()
            .hexpand(true)
            .vexpand(true)
            .content_fit(gtk::ContentFit::Contain)
            .css_classes(["preview"])
            .build();
        match gst::ElementFactory::make("gtk4paintablesink").build() {
            Ok(sink) => {
                let paintable = sink.property::<gdk::Paintable>("paintable");
                picture.set_paintable(Some(&paintable));
                pipeline.set_property("video-sink", &sink);
            }
            Err(e) => eprintln!("vidcut: no video preview: {e}"),
        }

        // Header bar: Open, Save, Import | Export, Undo, Redo.
        let header = gtk::HeaderBar::new();
        header.pack_start(&text_button(
            "Open…",
            "vc.open",
            "Open a saved project (Ctrl+O)",
        ));
        header.pack_start(&text_button(
            "Save",
            "vc.save",
            "Save the project (Ctrl+S, or Ctrl+Shift+S to save a copy)",
        ));
        header.pack_start(&separator());
        header.pack_start(&text_button(
            "Import…",
            "vc.import",
            "Add MP4 video, MP3 audio or JPG/PNG/WebP pictures (Ctrl+I)",
        ));
        let menu = menu_button();
        header.pack_start(&menu);
        header.pack_start(&crate::help::menu_button());
        header.pack_start(&settings_button());
        header.pack_start(&text_button(
            "♥ Donate",
            "vc.donate",
            "Support VidCut: opens the Ko-fi page in your web browser",
        ));
        let export_button = text_button(
            "Export MP4…",
            "vc.export",
            "Write the finished video (Ctrl+E)",
        );
        export_button.add_css_class("suggested-action");
        header.pack_end(&export_button);
        header.pack_end(&separator());
        header.pack_end(&icon_button(
            "edit-redo-symbolic",
            "vc.redo",
            "Redo (Ctrl+Shift+Z)",
        ));
        header.pack_end(&icon_button(
            "edit-undo-symbolic",
            "vc.undo",
            "Undo (Ctrl+Z)",
        ));

        // Transport and editing toolbar.
        let play_button = icon_button("media-playback-start-symbolic", "vc.play", "Play (Space)");
        let time_label = gtk::Label::new(Some("0:00.0 / 0:00.0"));
        time_label.add_css_class("numeric");
        time_label.set_width_chars(15);
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        bar.set_margin_start(6);
        bar.set_margin_end(6);
        bar.append(&icon_button(
            "media-skip-backward-symbolic",
            "vc.home",
            "Go to start (Home)",
        ));
        bar.append(&play_button);
        bar.append(&time_label);
        bar.append(&separator());
        for (label, action, tip) in [
            (
                "Cut",
                "vc.split",
                "Cut the selected clips, or every clip, at the red line (S)",
            ),
            (
                "Ungroup",
                "vc.ungroup",
                "Separate the sound from the selected video (U)",
            ),
            (
                "Delete",
                "vc.delete",
                "Delete the selected clips, or close the selected empty space (Delete)",
            ),
            (
                "Delete + close",
                "vc.ripple",
                "Delete the selected clips and close the space they leave (Shift+Delete)",
            ),
            (
                "To red line",
                "vc.to-playhead",
                "Move the selected clips so they start at the red line (P). \
                 You can also drag clips; comma/period nudge one frame, Shift+comma/period one second",
            ),
            (
                "Speed…",
                "vc.speed",
                "Speed up or slow down the selected clips, or the marked range on every track (R)",
            ),
        ] {
            bar.append(&text_button(label, action, tip));
        }
        bar.append(&separator());
        for (label, action, tip) in [
            (
                "Mark in",
                "vc.mark-in",
                "Mark the start of a range at the red line (I)",
            ),
            (
                "Mark out",
                "vc.mark-out",
                "Mark the end of a range at the red line (O)",
            ),
            (
                "Delete range",
                "vc.delete-range",
                "Cut out the marked range from every track and close it up (X)",
            ),
        ] {
            bar.append(&text_button(label, action, tip));
        }
        bar.append(&separator());
        bar.append(&text_button(
            "Close gaps",
            "vc.close-gaps",
            "Remove empty space where every track is empty (G)",
        ));
        bar.append(&separator());
        bar.append(&icon_button(
            "zoom-out-symbolic",
            "vc.zoom-out",
            "Zoom out (-)",
        ));
        bar.append(&icon_button(
            "zoom-fit-best-symbolic",
            "vc.zoom-fit",
            "Fit the whole edit (0)",
        ));
        bar.append(&icon_button(
            "zoom-in-symbolic",
            "vc.zoom-in",
            "Zoom in (+)",
        ));

        // Timeline.
        let area = gtk::DrawingArea::new();
        area.set_content_height(tv::height(tv::TITLES_H));
        area.set_content_width(800);
        area.set_focusable(true);
        let scroller = gtk::ScrolledWindow::builder()
            .child(&area)
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .min_content_height(tv::height(tv::TITLES_H))
            .build();
        // A scroll bar of its own under the tracks. The built-in one fades
        // away, or covers the lowest track.
        let scroll_bar = gtk::Scrollbar::builder()
            .orientation(gtk::Orientation::Horizontal)
            .adjustment(&scroller.hadjustment())
            .css_classes(["timeline"])
            .visible(false)
            .build();
        let timeline = gtk::Box::new(gtk::Orientation::Vertical, 0);
        timeline.append(&scroller);
        timeline.append(&scroll_bar);

        let status = gtk::Label::builder()
            .label(HINT)
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label", "status"])
            .build();

        let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
        content.set_margin_bottom(BOTTOM_MARGIN);
        // Cover boxes are outlined on a layer over the picture.
        let box_area = gtk::DrawingArea::builder()
            .hexpand(true)
            .vexpand(true)
            .build();
        let preview = gtk::Overlay::new();
        preview.set_child(Some(&picture));
        preview.add_overlay(&box_area);
        let note = full_screen::note_label();
        preview.add_overlay(&note);
        content.append(&preview);
        // On a narrow screen the toolbar scrolls sideways instead of
        // making the window wider than the screen.
        let bar_scroll = gtk::ScrolledWindow::builder()
            .child(&bar)
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .build();
        content.append(&bar_scroll);
        content.append(&timeline);
        content.append(&status);

        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("VidCut")
            .default_width(1360)
            .default_height(780)
            .titlebar(&header)
            .child(&content)
            .build();

        let editing_tools = vec![
            header.upcast(),
            bar_scroll.upcast(),
            timeline.upcast(),
            status.clone().upcast(),
        ];
        let this = VidCutWindow {
            inner: Rc::new(Inner {
                window,
                menu,
                engine: RefCell::new(engine),
                model: RefCell::new(Model::new()),
                view: RefCell::new(ViewState::default()),
                pipeline,
                actions: gio::SimpleActionGroup::new(),
                play_button,
                time_label,
                area,
                picture,
                box_area,
                preview,
                editing_tools,
                note,
                note_count: Cell::new(0),
                pointer: Cell::new((0.0, 0.0)),
                scroller,
                scroll_bar,
                status,
                playing: Cell::new(false),
                started: Cell::new(false),
                scrub_from: Cell::new(None),
                bus_watch: OnceCell::new(),
                pending: Cell::new(None),
                settling: Cell::new(false),
                settle_count: Cell::new(0),
                resync: Cell::new(false),
                freezing: Cell::new(false),
                project_path: RefCell::new(None),
                dirty: Cell::new(false),
                closing: Cell::new(false),
                autosave_count: Cell::new(0),
                export: RefCell::new(None),
                tracking: RefCell::new(None),
            }),
        };
        this.connect_actions();
        this.connect_timeline();
        this.connect_boxes();
        this.connect_full_screen();
        this.connect_misc();
        // Choosing from a submenu left the keyboard inside the closed menu, so
        // the shortcuts stopped working: hand it back to the timeline.
        if let Some(popover) = this.inner.menu.popover() {
            let w = this.weak();
            popover.connect_closed(move |_| {
                // Once the menu has finished closing.
                let w = w.clone();
                glib::idle_add_local_once(move || {
                    if let Some(this) = Self::from_weak(&w) {
                        this.inner.area.grab_focus();
                    }
                });
            });
        }
        this.update_actions();
        this
    }

    pub fn present(&self) {
        self.inner.window.present();
    }

    fn weak(&self) -> Weak<Inner> {
        Rc::downgrade(&self.inner)
    }

    fn from_weak(w: &Weak<Inner>) -> Option<Self> {
        w.upgrade().map(|inner| VidCutWindow { inner })
    }

    fn connect_actions(&self) {
        let inner = &self.inner;
        // Capture phase: the window sees the keys before a focused button
        // could swallow Space. The window has no text fields, so this is safe.
        let shortcuts = gtk::ShortcutController::new();
        shortcuts.set_propagation_phase(gtk::PropagationPhase::Capture);
        for &(name, accels, handler) in ACTIONS {
            let action = if effects_menu::TICKS.iter().any(|t| t.0 == name) {
                gio::SimpleAction::new_stateful(name, None, &false.to_variant())
            } else {
                gio::SimpleAction::new(name, None)
            };
            let w = self.weak();
            action.connect_activate(move |_, _| {
                if let Some(this) = Self::from_weak(&w)
                    && !this.full_screen_blocks(name)
                {
                    handler(&this);
                }
            });
            inner.actions.add_action(&action);
            for accel in accels {
                shortcuts.add_shortcut(gtk::Shortcut::new(
                    gtk::ShortcutTrigger::parse_string(accel),
                    Some(gtk::NamedAction::new(&format!("vc.{name}"))),
                ));
            }
        }
        self.connect_effects();
        // Help ▸ topic: opens the help window at that topic.
        let topic = gio::SimpleAction::new("help-topic", Some(glib::VariantTy::UINT32));
        let w = self.weak();
        topic.connect_activate(move |_, arg| {
            if let (Some(this), Some(i)) = (Self::from_weak(&w), arg.and_then(|a| a.get::<u32>())) {
                crate::help::show(this.inner.window.upcast_ref(), i as usize);
            }
        });
        inner.actions.add_action(&topic);
        inner.window.insert_action_group("vc", Some(&inner.actions));
        inner.window.add_controller(shortcuts);
    }

    fn connect_timeline(&self) {
        let inner = &self.inner;

        let w = self.weak();
        inner.area.set_draw_func(move |_, cr, width, height| {
            if let Some(this) = Self::from_weak(&w) {
                let inner = &this.inner;
                let mut view = inner.view.borrow_mut();
                let hadj = inner.scroller.hadjustment();
                view.scroll_x = hadj.value();
                view.visible_w = hadj.page_size().max(1.0);
                tv::draw(
                    cr,
                    width as f64,
                    height as f64,
                    &inner.model.borrow(),
                    &view,
                );
            }
        });
        // Redraw while scrolling so the lane names stay put.
        let area = inner.area.downgrade();
        inner
            .scroller
            .hadjustment()
            .connect_value_changed(move |_| {
                if let Some(a) = area.upgrade() {
                    a.queue_draw();
                }
            });

        // A wider or narrower window: the scroll bar may (no longer) be needed.
        let w = self.weak();
        inner
            .scroller
            .hadjustment()
            .connect_page_size_notify(move |_| {
                // Not in the middle of GTK's layout.
                let w = w.clone();
                glib::idle_add_local_once(move || {
                    if let Some(this) = Self::from_weak(&w) {
                        this.resize_timeline();
                    }
                });
            });

        // Clicks: select clips or empty space, or move the red line on the ruler.
        let click = gtk::GestureClick::new();
        let w = self.weak();
        click.connect_pressed(move |g, n, x, y| {
            let Some(this) = Self::from_weak(&w) else {
                return;
            };
            let state = g.current_event_state();
            let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
            let alt = state.contains(gdk::ModifierType::ALT_MASK);
            this.on_click(x, y, ctrl, alt);
            if n == 2
                && tv::fade_at(&this.inner.model.borrow(), &this.inner.view.borrow(), x, y)
                    .is_some()
            {
                let w = this.weak();
                glib::idle_add_local_once(move || {
                    if let Some(this) = Self::from_weak(&w) {
                        this.choose_transition_length();
                    }
                });
            }
            if n == 2
                && tv::title_at(&this.inner.model.borrow(), &this.inner.view.borrow(), x, y)
                    .is_some()
            {
                // Once the click is finished, so the drag it also starts ends.
                let w = this.weak();
                glib::idle_add_local_once(move || {
                    if let Some(this) = Self::from_weak(&w) {
                        this.edit_title();
                    }
                });
            }
        });
        inner.area.add_controller(click);

        // Dragging: on the ruler moves the red line, on a fade's handle or a picture's right edge
        // changes its length, on a clip moves it (and the other selected clips).
        let drag = gtk::GestureDrag::new();
        let w = self.weak();
        drag.connect_drag_begin(move |_, x, y| {
            let Some(this) = Self::from_weak(&w) else {
                return;
            };
            let inner = &this.inner;
            inner.scrub_from.set(Some((x, y)));
            let edge = tv::image_edge_at(&inner.model.borrow(), &inner.view.borrow(), x, y);
            let hit = tv::hit(&inner.model.borrow(), &inner.view.borrow(), x, y);
            let title = tv::title_at(&inner.model.borrow(), &inner.view.borrow(), x, y);
            let fade = tv::fade_at(&inner.model.borrow(), &inner.view.borrow(), x, y);
            let mut view = inner.view.borrow_mut();
            if let Some((id, edge)) = title {
                let len = inner.model.borrow().title(id).map_or(0, |t| t.duration);
                if edge {
                    view.title_resize = Some((id, len));
                } else {
                    view.title_moving = Some((id, 0));
                }
            } else if let Some((id, side, true)) = fade {
                let len = inner.model.borrow().clip(id).map_or(0, |c| {
                    let (enter, leave) = c.transition_lens();
                    if side == Side::Start { enter } else { leave }
                });
                view.fade_drag = Some(tv::FadeDrag {
                    clip: id,
                    side,
                    from: len,
                    now: len,
                });
            } else if let Some(id) = edge {
                let len = inner
                    .model
                    .borrow()
                    .clip(id)
                    .map(|c| c.duration)
                    .unwrap_or(0);
                view.resize = Some((id, len));
            } else if let Hit::Clip(id) = hit {
                let ids = if view.selection.contains(&id) {
                    view.selection.clone()
                } else {
                    inner.model.borrow().with_groups(&[id])
                };
                view.moving = Some((ids, 0));
            }
        });
        let w = self.weak();
        drag.connect_drag_update(move |_, dx, dy| {
            let Some(this) = Self::from_weak(&w) else {
                return;
            };
            let Some((x, y)) = this.inner.scrub_from.get() else {
                return;
            };
            if this.drag_title(dx) || this.drag_fade(dx) {
                return;
            }
            let (resizing, moving) = {
                let view = this.inner.view.borrow();
                (view.resize, view.moving.clone())
            };
            if let Some((id, _)) = resizing {
                let start = this
                    .inner
                    .model
                    .borrow()
                    .clip(id)
                    .map(|c| c.start)
                    .unwrap_or(0);
                let t = this.inner.view.borrow().t_of(x + dx);
                // Whole tenths of a second, at least a fifth of a second.
                let len = (t.saturating_sub(start) + 50_000_000) / 100_000_000 * 100_000_000;
                let len = len.max(200_000_000);
                this.inner.view.borrow_mut().resize = Some((id, len));
                this.set_status(&format!("Picture shows for {}.", format_time(len)));
                this.inner.area.queue_draw();
            } else if let Some((ids, _)) = moving {
                // Ignore tiny wobbles of a plain click.
                let raw = if dx.abs() < 3.0 {
                    0
                } else {
                    (dx / this.inner.view.borrow().pps * SECOND as f64) as i64
                };
                let delta = if raw == 0 {
                    0
                } else {
                    tv::snap_delta(
                        &this.inner.model.borrow(),
                        &this.inner.view.borrow(),
                        &ids,
                        raw,
                    )
                };
                let first = {
                    let model = this.inner.model.borrow();
                    ids.iter()
                        .filter_map(|&id| model.clip(id))
                        .map(|c| c.start)
                        .min()
                        .unwrap_or(0)
                };
                let delta = delta.max(-(first as i64));
                // Sound on its own can go to the other sound track.
                let titles_h = this.inner.view.borrow().titles_h;
                let track = tv::dragged_to(titles_h, y, y + dy)
                    .filter(|_| this.inner.model.borrow().can_change_track(&ids));
                {
                    let mut view = this.inner.view.borrow_mut();
                    view.moving = Some((ids, delta));
                    view.moving_to = track;
                }
                let to = track.map_or(String::new(), |l| format!(" to the {} track", l.name()));
                this.set_status(&format!(
                    "Moving{to}: starts at {}. Let go to drop it there.",
                    format_time((first as i64 + delta) as Ns)
                ));
                this.inner.area.queue_draw();
            } else if y < tv::RULER_H {
                let t = this.inner.view.borrow().t_of(x + dx);
                this.seek(t);
            }
        });
        let w = self.weak();
        drag.connect_drag_end(move |_, _, _| {
            let Some(this) = Self::from_weak(&w) else {
                return;
            };
            this.inner.scrub_from.set(None);
            this.drop_title();
            this.drop_fade();
            let (resized, moved, track) = {
                let mut view = this.inner.view.borrow_mut();
                (
                    view.resize.take(),
                    view.moving.take(),
                    view.moving_to.take(),
                )
            };
            if let Some((id, len)) = resized {
                let changed = this
                    .inner
                    .model
                    .borrow()
                    .clip(id)
                    .is_some_and(|c| c.duration != len);
                if changed {
                    this.run_edit(
                        &format!("Picture now shows for {}.", format_time(len)),
                        |m, _| m.set_image_length(id, len),
                    );
                }
            }
            if let Some((ids, delta)) = moved
                && (delta != 0 || track.is_some())
            {
                let done = match track {
                    Some(Lane::Audio) => {
                        "Moved to the Audio track. If this is speech, Menu ▸ Lower music under \
                         speech… makes the music on the MP3 track quieter under it."
                    }
                    Some(_) => "Moved to the MP3 track.",
                    None => "Moved.",
                };
                this.run_edit(done, |m, _| m.place_clips(&ids, delta, track));
            }
            this.inner.area.queue_draw();
        });
        inner.area.add_controller(drag);

        // Mouse pointer: sideways arrow on a picture's right edge, a hand over clips.
        let motion = gtk::EventControllerMotion::new();
        let w = self.weak();
        motion.connect_motion(move |_, x, y| {
            let Some(this) = Self::from_weak(&w) else {
                return;
            };
            let inner = &this.inner;
            let model = inner.model.borrow();
            let view = inner.view.borrow();
            let on_fade = tv::fade_at(&model, &view, x, y).is_some_and(|f| f.2);
            let cursor = if view.resize.is_some()
                || view.fade_drag.is_some()
                || on_fade
                || view.title_resize.is_some()
                || tv::title_at(&model, &view, x, y).is_some_and(|(_, edge)| edge)
                || tv::image_edge_at(&model, &view, x, y).is_some()
            {
                Some("ew-resize")
            } else if view.moving_to.is_some() || view.moving.as_ref().is_some_and(|(_, d)| *d != 0)
            {
                Some("grabbing")
            } else if matches!(tv::hit(&model, &view, x, y), Hit::Clip(_) | Hit::Title(_)) {
                Some("grab")
            } else {
                None
            };
            inner.area.set_cursor_from_name(cursor);
        });
        inner.area.add_controller(motion);

        // Mouse wheel scrolls sideways; Ctrl+wheel zooms.
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        let w = self.weak();
        scroll.connect_scroll(move |c, dx, dy| {
            let Some(this) = Self::from_weak(&w) else {
                return glib::Propagation::Proceed;
            };
            if c.current_event_state()
                .contains(gdk::ModifierType::CONTROL_MASK)
            {
                this.zoom(if dy < 0.0 { 1.25 } else { 0.8 });
            } else {
                let hadj = this.inner.scroller.hadjustment();
                hadj.set_value(hadj.value() + (dx + dy) * 40.0);
            }
            glib::Propagation::Stop
        });
        inner.area.add_controller(scroll);
    }

    fn connect_misc(&self) {
        let inner = &self.inner;

        // Drag files from the file manager onto the window.
        let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        let w = self.weak();
        drop.connect_drop(move |_, value, _, _| {
            let (Some(this), Ok(list)) = (Self::from_weak(&w), value.get::<gdk::FileList>()) else {
                return false;
            };
            let paths: Vec<_> = list.files().iter().filter_map(|f| f.path()).collect();
            this.import_files(&paths);
            true
        });
        inner.window.add_controller(drop);

        // Messages from the pipeline: end of playback and errors.
        let w = self.weak();
        let guard = inner
            .pipeline
            .bus()
            .expect("pipelines have a bus")
            .add_watch_local(move |_, msg| {
                if let Some(this) = Self::from_weak(&w) {
                    this.on_bus_message(msg);
                }
                glib::ControlFlow::Continue
            })
            .expect("only one bus watch is added");
        let _ = inner.bus_watch.set(guard);

        // Follow playback twenty times a second.
        let w = self.weak();
        glib::timeout_add_local(Duration::from_millis(50), move || {
            match Self::from_weak(&w) {
                Some(this) => {
                    this.update_position();
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            }
        });

        // The window owns this object until it closes; then playback stops and it is freed.
        let keep_alive = RefCell::new(Some(self.clone()));
        inner.window.connect_close_request(move |_| {
            let Some(this) = keep_alive.borrow().clone() else {
                return glib::Propagation::Proceed;
            };
            // A saved project: save the last changes and close.
            this.autosave();
            if this.inner.dirty.get() && !this.inner.closing.get() {
                this.confirm_discard("Close without saving?", "Close without saving", |w| {
                    w.inner.closing.set(true);
                    w.inner.window.close();
                });
                return glib::Propagation::Stop;
            }
            this.cancel_export();
            let _ = this.inner.pipeline.set_state(gst::State::Null);
            keep_alive.take();
            glib::Propagation::Proceed
        });
    }

    // ----- Importing -----

    fn choose_files(&self) {
        let media = gtk::FileFilter::new();
        media.set_name(Some("Video, audio and pictures (MP4, MP3, JPG, PNG, WebP)"));
        for ext in ["mp4", "mp3", "jpg", "jpeg", "png", "webp"] {
            media.add_pattern(&format!("*.{ext}"));
            media.add_pattern(&format!("*.{}", ext.to_uppercase()));
        }
        for mime in [
            "video/mp4",
            "audio/mpeg",
            "image/jpeg",
            "image/png",
            "image/webp",
        ] {
            media.add_mime_type(mime);
        }
        let all = gtk::FileFilter::new();
        all.set_name(Some("All files"));
        all.add_pattern("*");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&media);
        filters.append(&all);

        let dialog = gtk::FileDialog::builder()
            .title("Import video, audio or pictures")
            .filters(&filters)
            .default_filter(&media)
            .modal(true)
            .build();
        let w = self.weak();
        dialog.open_multiple(
            Some(&self.inner.window),
            None::<&gio::Cancellable>,
            move |result| {
                let (Some(this), Ok(files)) = (Self::from_weak(&w), result) else {
                    return; // cancelled
                };
                let paths: Vec<_> = files
                    .iter::<gio::File>()
                    .flatten()
                    .filter_map(|f| f.path())
                    .collect();
                this.import_files(&paths);
            },
        );
    }

    /// Adds files at the end of their tracks.
    pub fn import_files(&self, paths: &[PathBuf]) {
        let mut errors = Vec::new();
        let (mut added, mut pictures) = (0, 0);
        for path in paths {
            match self.import_one(path) {
                Ok(image) => {
                    added += 1;
                    pictures += image as usize;
                }
                Err(msg) => errors.push(msg),
            }
        }
        if added > 0 {
            self.after_edit();
            self.zoom_fit();
            if pictures > 0 {
                self.set_status(&format!(
                    "Imported {added} file(s). Pictures show for 5 seconds: drag a picture's right edge to change that."
                ));
            } else {
                self.set_status(&format!("Imported {added} file(s). {HINT}"));
            }
        }
        if !errors.is_empty() {
            self.show_error("Could not import file", &errors.join("\n"));
        }
    }

    /// Returns whether the file was a picture.
    fn import_one(&self, path: &Path) -> Result<bool, String> {
        let inner = &self.inner;
        let source = inner.engine.borrow_mut().probe(path)?;
        let (uri, has_audio, image) = (source.uri.clone(), source.has_audio, source.image);
        let index = inner.model.borrow_mut().add_source(source);
        inner.model.borrow_mut().append(index)?;
        if has_audio && !inner.view.borrow().peaks.contains_key(&index) {
            self.load_waveform(index, uri);
        }
        Ok(image)
    }

    /// Reads the sound in the background and draws it when ready.
    fn load_waveform(&self, index: usize, uri: String) {
        let w = self.weak();
        let of = uri.clone();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || engine::waveform(&uri)).await;
            let Some(this) = Self::from_weak(&w) else {
                return;
            };
            match result {
                Ok(Ok(peaks)) => {
                    // Another project may have been opened meanwhile.
                    let same = |s: &crate::model::Source| s.uri == of;
                    if !this
                        .inner
                        .model
                        .borrow()
                        .sources
                        .get(index)
                        .is_some_and(same)
                    {
                        return;
                    }
                    this.heard(index, &peaks);
                    this.inner
                        .view
                        .borrow_mut()
                        .peaks
                        .insert(index, Rc::new(peaks));
                    this.inner.area.queue_draw();
                }
                Ok(Err(e)) => {
                    eprintln!("vidcut: no waveform: {e}");
                    // Nothing to follow, rather than waiting for ever.
                    this.heard(index, &volume::Waveform::default());
                }
                Err(_) => eprintln!("vidcut: waveform reader stopped"),
            }
        });
    }

    // ----- Editing -----

    /// Runs an edit; on success refreshes playback and the timeline, otherwise shows why not.
    fn run_edit(
        &self,
        done: &str,
        f: impl FnOnce(&mut Model, &ViewState) -> EditResult<()>,
    ) -> bool {
        let result = {
            let view = self.inner.view.borrow();
            f(&mut self.inner.model.borrow_mut(), &view)
        };
        match result {
            Ok(()) => {
                self.after_edit();
                self.set_status(done);
                true
            }
            Err(msg) => {
                self.set_status(&msg);
                false
            }
        }
    }

    fn selection(&self) -> Vec<u64> {
        self.inner.view.borrow().selection.clone()
    }

    fn split(&self) {
        let ids = self.selection();
        self.run_edit(
            "Cut. To remove a section: cut at both ends, click the piece between, press Delete + close.",
            |m, v| {
            m.split(&ids, v.playhead).map(|_| ())
        });
    }

    fn ungroup(&self) {
        let ids = self.selection();
        self.run_edit(
            "Sound separated. Select the video or the sound and press Delete to remove it.",
            |m, _| m.ungroup(&ids).map(|_| ()),
        );
    }

    /// Selected clips that play sound.
    fn sound_selection(&self) -> Vec<u64> {
        let model = self.inner.model.borrow();
        self.selection()
            .into_iter()
            .filter(|&id| model.has_sound(id))
            .collect()
    }

    fn set_volume_ref(&self) {
        let Some(id) = self.sound_selection().first().copied() else {
            self.set_status(
                "Select a clip with sound first. For a video whose sound was separated, select its sound in the Audio track.",
            );
            return;
        };
        self.inner.view.borrow_mut().volume_ref = Some(id);
        self.set_status(
            "Volume reference set (★). Now select the clips to change and choose Menu ▸ Match volume to reference.",
        );
        self.update_actions();
        self.inner.area.queue_draw();
    }

    /// Makes the selected clips as loud as the reference clip.
    fn match_volume(&self) {
        let result = (|| {
            let model = self.inner.model.borrow();
            let view = self.inner.view.borrow();
            let reference = view
                .volume_ref
                .and_then(|r| model.clip(r))
                .filter(|c| model.has_sound(c.id))
                .ok_or("Choose a volume reference first: select it, then Menu ▸ Use as volume reference.")?;
            let level = |c: &crate::model::Clip| {
                let wave = view
                    .peaks
                    .get(&c.source)
                    .ok_or("Still reading the sound. Try again in a moment.")?;
                volume::measure(c, wave).ok_or("silent")
            };
            let ref_level = level(reference).map_err(|e| {
                if e == "silent" {
                    "The reference clip is silent, so there is nothing to match."
                } else {
                    e
                }
            })?;
            let mut volumes = Vec::new();
            let (mut held, mut silent) = (0, 0);
            for id in self.sound_selection() {
                let Some(c) = model.clip(id).filter(|c| c.id != reference.id) else {
                    continue;
                };
                match level(c) {
                    Ok(l) => {
                        let (v, limited) = volume::matching_volume(ref_level, reference.volume, l);
                        held += limited as usize;
                        volumes.push((id, v));
                    }
                    Err("silent") => silent += 1,
                    Err(e) => return Err(e),
                }
            }
            if volumes.is_empty() && silent == 0 {
                return Err("Select the clips to change (not the reference itself).");
            }
            Ok((volumes, held, silent))
        })();
        let (volumes, held, silent) = match result {
            Ok(r) => r,
            Err(e) => {
                self.set_status(e);
                return;
            }
        };
        let mut done = format!(
            "Volume matched on {} clip{}.",
            volumes.len(),
            if volumes.len() == 1 { "" } else { "s" }
        );
        if held > 0 {
            done.push_str(&format!(
                " {held} could not be raised all the way without distorting its loudest part."
            ));
        }
        if silent > 0 {
            done.push_str(&format!(" {silent} silent clip(s) left as they were."));
        }
        if volumes.is_empty() {
            self.set_status(&done);
            return;
        }
        self.run_edit(&done, |m, _| m.set_volumes(&volumes));
    }

    /// Sets the volume of the selected clips by hand.
    fn choose_volume(&self) {
        let ids = self.sound_selection();
        let Some(&first) = ids.first() else {
            self.set_status("Select a clip with sound first.");
            return;
        };
        let current = self
            .inner
            .model
            .borrow()
            .clip(first)
            .map(|c| c.volume)
            .unwrap_or(1.0);
        let what = if ids.len() == 1 {
            "Volume of the selected clip".to_string()
        } else {
            format!("Volume of {} clips", ids.len())
        };
        let max_db = volume::to_db(volume::MAX_VOLUME);
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, -30.0, max_db, 0.5);
        scale.set_width_request(360);
        scale.set_value(volume::to_db(current).max(-30.0));
        scale.add_mark(0.0, gtk::PositionType::Bottom, Some("normal"));
        scale.add_mark(-30.0, gtk::PositionType::Bottom, Some("quiet"));
        scale.add_mark(max_db, gtk::PositionType::Bottom, Some("loud"));
        let label = gtk::Label::new(Some(&volume::db_label(current.max(volume::from_db(-30.0)))));
        label.set_width_chars(9);
        let l = label.clone();
        scale.connect_value_changed(move |s| {
            l.set_text(&volume::db_label(volume::from_db(s.value())))
        });
        let mute = gtk::CheckButton::with_label("Mute (no sound)");
        mute.set_active(current <= 0.0);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.append(&scale);
        row.append(&label);
        let cancel = gtk::Button::with_label("Cancel");
        let reset = gtk::Button::with_label("Normal");
        let apply = gtk::Button::with_label("Apply");
        apply.add_css_class("suggested-action");
        let s = scale.clone();
        let m = mute.clone();
        reset.connect_clicked(move |_| {
            s.set_value(0.0);
            m.set_active(false);
        });
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::End);
        buttons.append(&reset);
        buttons.append(&cancel);
        buttons.append(&apply);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.set_margin_top(18);
        content.set_margin_bottom(18);
        content.set_margin_start(18);
        content.set_margin_end(18);
        content.append(&gtk::Label::builder().label(&what).xalign(0.0).build());
        content.append(&row);
        content.append(&mute);
        content.append(&buttons);
        let dialog = gtk::Window::builder()
            .title("Volume")
            .transient_for(&self.inner.window)
            .modal(true)
            .resizable(false)
            .child(&content)
            .build();
        let d = dialog.clone();
        cancel.connect_clicked(move |_| d.close());
        let w = self.weak();
        let d = dialog.clone();
        apply.connect_clicked(move |_| {
            let v = if mute.is_active() {
                0.0
            } else {
                volume::from_db(scale.value())
            };
            d.close();
            let Some(this) = Self::from_weak(&w) else {
                return;
            };
            let volumes: Vec<(u64, f64)> = ids.iter().map(|&id| (id, v)).collect();
            this.run_edit(
                &format!("Volume set to {}.", volume::db_label(v)),
                |m, _| m.set_volumes(&volumes),
            );
        });
        dialog.present();
    }

    fn group_clips(&self) {
        let ids = self.selection();
        let mut grouped = Vec::new();
        if self.run_edit(
            "Grouped. Clicking any of these clips now selects them all, so they move together. \
             Alt+click picks just one.",
            |m, _| m.group(&ids).map(|g| grouped = g),
        ) {
            self.inner.view.borrow_mut().selection = grouped;
            self.update_actions();
            self.inner.area.queue_draw();
        }
    }

    fn ungroup_clips(&self) {
        let ids = self.selection();
        self.run_edit(
            "Group broken up. Each clip can be moved on its own again.",
            |m, _| m.ungroup_clips(&ids),
        );
    }

    /// Drags a title along the Titles track, or its right edge; false when
    /// neither is being dragged.
    fn drag_title(&self, dx: f64) -> bool {
        let inner = &self.inner;
        let mut view = inner.view.borrow_mut();
        let model = inner.model.borrow();
        let grabbed = view
            .title_moving
            .map(|m| m.0)
            .or(view.title_resize.map(|r| r.0));
        let Some(t) = grabbed.and_then(|id| model.title(id)) else {
            return false;
        };
        // Ignore tiny wobbles of a plain click.
        let raw = if dx.abs() < 3.0 {
            0
        } else {
            (dx / view.pps * SECOND as f64) as i64
        };
        let snap = |edges: &[Ns]| match raw {
            0 => 0,
            _ => tv::snap_edges(&model, &view, &[], edges, raw),
        };
        let say = if view.title_moving.is_some() {
            let last = model.duration().saturating_sub(SECOND / 2) as i64;
            let to = (t.start as i64 + snap(&[t.start, t.end()])).clamp(0, last);
            view.title_moving = Some((t.id, to - t.start as i64));
            format!("Moving: the title starts at {}.", format_time(to as Ns))
        } else {
            let len = (t.duration as i64 + snap(&[t.end()])).max(SECOND as i64 / 2) as Ns;
            view.title_resize = Some((t.id, len));
            format!("The title shows for {}.", format_time(len))
        };
        drop(model);
        drop(view);
        self.set_status(&say);
        inner.area.queue_draw();
        true
    }

    fn drop_title(&self) {
        let (moved, resized) = {
            let mut view = self.inner.view.borrow_mut();
            (view.title_moving.take(), view.title_resize.take())
        };
        if let Some((id, delta)) = moved
            && delta != 0
        {
            self.run_edit("Title moved.", |m, _| m.move_title(id, delta));
            self.say_title_start(id);
        }
        if let Some((id, len)) = resized
            && self
                .inner
                .model
                .borrow()
                .title(id)
                .is_some_and(|t| t.duration != len)
        {
            self.run_edit(
                &format!("The title now shows for {}.", format_time(len)),
                |m, _| m.change_title(id, |t| t.duration = len),
            );
        }
    }

    fn delete(&self) {
        if self.inner.view.borrow().selection.is_empty()
            && self.inner.view.borrow().title_sel.is_some()
        {
            self.delete_title();
            return;
        }
        if self.inner.view.borrow().selection.is_empty() && self.selected_box().is_some() {
            self.delete_box();
            return;
        }
        let gap = self.inner.view.borrow().gap;
        if let Some((lane, a, _)) = gap {
            self.run_edit("Empty space closed.", |m, _| m.close_gap(lane, a));
            return;
        }
        let ids = self.selection();
        self.run_edit(
            "Deleted. Click the empty space and press Delete to close it up.",
            |m, _| m.delete(&ids),
        );
    }

    /// Length of one video frame (from the first video; 1/30 s without one).
    fn frame_ns(&self) -> Ns {
        let model = self.inner.model.borrow();
        model
            .sources
            .iter()
            .filter(|s| !s.image)
            .find_map(|s| s.video)
            .filter(|f| f.fps_n > 0)
            .map(|f| SECOND * f.fps_d as Ns / f.fps_n as Ns)
            .unwrap_or(SECOND / 30)
    }

    fn nudge_frames(&self, frames: i64) {
        let delta = frames * self.frame_ns() as i64;
        self.nudge(delta);
    }

    fn nudge_seconds(&self, seconds: i64) {
        self.nudge(seconds * SECOND as i64);
    }

    /// Moves the selected clips; with nothing selected, moves the red line.
    fn nudge(&self, delta: i64) {
        let ids = self.selection();
        if ids.is_empty() && self.nudge_title(delta) {
            return;
        }
        if ids.is_empty() {
            let t = self.inner.view.borrow().playhead as i64 + delta;
            self.seek(t.max(0) as Ns);
            return;
        }
        if self.run_edit("Moved.", |m, _| m.move_clips(&ids, delta)) {
            self.show_selected_start();
        }
    }

    fn move_to_playhead(&self) {
        let ids = self.selection();
        if ids.is_empty() && self.title_to_playhead() {
            return;
        }
        if self.run_edit("Moved to the red line.", |m, v| {
            m.move_clips_to(&ids, v.playhead)
        }) {
            self.show_selected_start();
        }
    }

    /// Asks for a speed and applies it to the selected clips, or with nothing
    /// selected, to the marked range on every track.
    fn choose_speed(&self) {
        let inner = &self.inner;
        let (what, current, range) = {
            let model = inner.model.borrow();
            let view = inner.view.borrow();
            let picked: Vec<&crate::model::Clip> = view
                .selection
                .iter()
                .filter_map(|&id| model.clip(id))
                .filter(|c| !model.is_still(c))
                .collect();
            if let Some(first) = picked.first() {
                let what = if picked.len() == 1 {
                    format!("Speed of {}", model.sources[first.source].file_name())
                } else {
                    format!("Speed of {} clips", picked.len())
                };
                (what, first.speed, None)
            } else if let Some((a, b)) = view.marked_range() {
                (
                    format!(
                        "Speed of {} to {} on every track",
                        format_time(a),
                        format_time(b)
                    ),
                    1.0,
                    Some((a, b)),
                )
            } else {
                drop(model);
                drop(view);
                self.set_status(
                    "Select a clip (or mark a range with I and O) to change its speed.",
                );
                return;
            }
        };

        let spin = gtk::SpinButton::with_range(MIN_SPEED, MAX_SPEED, 0.05);
        spin.set_digits(2);
        spin.set_value(current);
        let presets = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        for p in [0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 4.0] {
            let b = gtk::Button::with_label(&format!("{}×", tv::speed_label(p)));
            let spin = spin.clone();
            b.connect_clicked(move |_| spin.set_value(p));
            presets.append(&b);
        }
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.append(&gtk::Label::new(Some("Speed:")));
        row.append(&spin);
        row.append(&gtk::Label::new(Some(
            "× (2 = twice as fast, 0.5 = half speed)",
        )));
        let cancel = gtk::Button::with_label("Cancel");
        let apply = gtk::Button::with_label("Apply");
        apply.add_css_class("suggested-action");
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::End);
        buttons.append(&cancel);
        buttons.append(&apply);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.set_margin_top(18);
        content.set_margin_bottom(18);
        content.set_margin_start(18);
        content.set_margin_end(18);
        content.append(&gtk::Label::builder().label(&what).xalign(0.0).build());
        content.append(&presets);
        content.append(&row);
        content.append(&buttons);
        let dialog = gtk::Window::builder()
            .title("Change speed")
            .transient_for(&inner.window)
            .modal(true)
            .resizable(false)
            .child(&content)
            .build();
        let d = dialog.clone();
        cancel.connect_clicked(move |_| d.close());
        let w = self.weak();
        let d = dialog.clone();
        let ids = self.selection();
        apply.connect_clicked(move |_| {
            let speed = spin.value();
            d.close();
            let Some(this) = Self::from_weak(&w) else {
                return;
            };
            let done = format!("Speed set to {}×.", tv::speed_label(speed));
            match range {
                Some((a, b)) => {
                    this.run_edit(&done, |m, _| m.set_speed_range(a, b, speed));
                }
                None => {
                    this.run_edit(&done, |m, _| m.set_speed(&ids, speed));
                }
            }
        });
        dialog.present();
        apply.grab_focus();
    }

    /// Says where the selected clips now start.
    fn show_selected_start(&self) {
        let start = {
            let model = self.inner.model.borrow();
            let view = self.inner.view.borrow();
            view.selection
                .iter()
                .filter_map(|&id| model.clip(id))
                .map(|c| c.start)
                .min()
        };
        if let Some(t) = start {
            self.set_status(&format!(
                "Moved: now starts at {}. Comma/period nudge one frame, Shift for one second.",
                format_time(t)
            ));
        }
    }

    fn ripple_delete(&self) {
        let ids = self.selection();
        self.run_edit("Deleted and closed up.", |m, _| m.ripple_delete(&ids));
    }

    fn mark(&self, start: bool) {
        let range = {
            let mut view = self.inner.view.borrow_mut();
            let t = view.playhead;
            if start {
                view.mark_in = Some(t);
            } else {
                view.mark_out = Some(t);
            }
            view.marked_range()
        };
        match range {
            Some((a, b)) => self.set_status(&format!(
                "Marked {} to {}. Press X to delete it from every track.",
                format_time(a),
                format_time(b)
            )),
            None => self.set_status("Now move the red line and mark the other end."),
        }
        self.update_actions();
        self.inner.area.queue_draw();
    }

    fn delete_range(&self) {
        let Some((a, b)) = self.inner.view.borrow().marked_range() else {
            self.set_status("Mark a start (I) and an end (O) first.");
            return;
        };
        if self.run_edit("Range deleted and closed up.", |m, _| m.delete_range(a, b)) {
            {
                let mut view = self.inner.view.borrow_mut();
                (view.mark_in, view.mark_out) = (None, None);
            }
            self.update_actions();
            self.seek(a);
        }
    }

    fn close_all_gaps(&self) {
        self.run_edit("Empty space removed.", |m, _| m.close_all_gaps());
    }

    fn undo(&self, undo: bool) {
        let changed = {
            let mut m = self.inner.model.borrow_mut();
            if undo { m.undo() } else { m.redo() }
        };
        if changed {
            self.after_edit();
            self.set_status(if undo { "Undone." } else { "Redone." });
        }
    }

    fn clear_selection(&self) {
        if self.stop_drawing_box() {
            self.set_status(HINT);
            return;
        }
        {
            let mut view = self.inner.view.borrow_mut();
            view.selection.clear();
            view.title_sel = None;
            view.gap = None;
            (view.mark_in, view.mark_out) = (None, None);
        }
        self.update_actions();
        self.set_status(HINT);
        self.inner.area.queue_draw();
    }

    /// Brings playback and the timeline in line with the model after any change.
    fn after_edit(&self) {
        self.set_dirty(true);
        self.refresh();
    }

    /// The same for something that is not a change to save.
    fn refresh(&self) {
        let inner = &self.inner;
        if inner.settling.get() && inner.started.get() && !inner.model.borrow().is_empty() {
            // The preview is still busy with the last change (for example when
            // a key is held down). Show the edit now; the preview catches up
            // as soon as it is ready.
            inner.resync.set(true);
            {
                let model = inner.model.borrow();
                let mut view = inner.view.borrow_mut();
                view.selection.retain(|&id| model.clip(id).is_some());
                view.title_sel = view.title_sel.filter(|&id| model.title(id).is_some());
                view.gap = None;
                view.playhead = view.playhead.min(model.duration());
            }
            self.show_time();
            self.resize_timeline();
            self.update_actions();
            inner.area.queue_draw();
            return;
        }
        inner.resync.set(false);
        let was_playing = inner.playing.get();
        // Pause while the timeline changes; the change is applied before
        // playback carries on.
        if inner.started.get() {
            let _ = inner.pipeline.set_state(gst::State::Paused);
        }
        let result = inner.engine.borrow_mut().sync(&inner.model.borrow());
        if let Err(e) = result {
            self.show_error("Playback could not be updated", &e);
        }

        // Forget selections that no longer exist.
        let (empty, duration) = {
            let model = inner.model.borrow();
            let mut view = inner.view.borrow_mut();
            view.selection.retain(|&id| model.clip(id).is_some());
            view.title_sel = view.title_sel.filter(|&id| model.title(id).is_some());
            view.gap = None;
            view.playhead = view.playhead.min(model.duration());
            (model.is_empty(), model.duration())
        };

        if empty {
            let _ = inner.pipeline.set_state(gst::State::Null);
            inner.started.set(false);
            self.set_playing(false);
        } else {
            let t = inner.view.borrow().playhead;
            let resume = was_playing && t + 100_000_000 < duration;
            if inner.started.get() {
                // The timeline change is already applied (commit_sync): go back
                // to the red line and carry on playing if it was.
                self.seek(t);
                if resume {
                    let _ = inner.pipeline.set_state(gst::State::Playing);
                }
            } else {
                // First frame. Once it is ready (ASYNC_DONE), go to the red line.
                inner.pending.set(Some((t, resume)));
                self.start_settling();
                let _ = inner.pipeline.set_state(gst::State::Paused);
                inner.started.set(true);
            }
            self.set_playing(resume);
        }
        self.show_time();
        self.resize_timeline();
        self.update_actions();
        inner.area.queue_draw();
    }

    /// Greys out what can't be done right now.
    fn update_actions(&self) {
        let inner = &self.inner;
        let model = inner.model.borrow();
        let view = inner.view.borrow();
        let has = !model.is_empty();
        let selected = !view.selection.is_empty();
        let linked = view
            .selection
            .iter()
            .any(|&id| model.clip(id).is_some_and(|c| c.linked));
        let enable = |name: &str, on: bool| {
            if let Some(a) = inner
                .actions
                .lookup_action(name)
                .and_then(|a| a.downcast::<gio::SimpleAction>().ok())
            {
                a.set_enabled(on);
            }
        };
        for name in [
            "play",
            "full-screen",
            "split",
            "mark-in",
            "mark-out",
            "close-gaps",
            "home",
            "end",
            "back",
            "forward",
            "back-small",
            "forward-small",
            "zoom-fit",
        ] {
            enable(name, has);
        }
        let video = model.clips().iter().any(|c| c.lane == Lane::Video);
        enable("crop", video);
        enable("freeze", video);
        enable("export", has && inner.export.borrow().is_none());
        enable("ungroup", linked);
        enable("group-clips", model.can_group(&view.selection));
        enable("ungroup-clips", model.in_group(&view.selection));
        let box_sel = view.box_sel.is_some_and(|id| model.cover_box(id).is_some());
        enable("add-box", has);
        enable("cover-follow", has);
        enable("box-follow", box_sel);
        enable("box-round", box_sel);
        enable("box-colour", box_sel);
        enable("box-time", box_sel);
        enable("delete-box", box_sel);
        let sel_box = view.box_sel.and_then(|id| model.cover_box(id));
        enable("box-hide", box_sel);
        enable("box-show", box_sel);
        enable(
            "box-still",
            sel_box.is_some_and(|b| b.keys.len() > 1 || b.keys.iter().any(|k| !k.visible)),
        );
        let sound = view.selection.iter().any(|&id| model.has_sound(id));
        enable("volume-ref", sound);
        enable("volume", sound);
        enable("under-speech", !model.music(&view.selection).is_empty());
        let reference = view.volume_ref.filter(|&r| model.has_sound(r));
        enable(
            "match-volume",
            reference.is_some()
                && view
                    .selection
                    .iter()
                    .any(|&id| Some(id) != reference && model.has_sound(id)),
        );
        let title_sel = view.title_sel.is_some_and(|id| model.title(id).is_some());
        enable("add-title", has);
        enable("edit-title", title_sel);
        enable("delete-title", title_sel);
        enable(
            "delete",
            selected || view.gap.is_some() || box_sel || title_sel,
        );
        enable("ripple", selected);
        enable(
            "speed",
            view.selection
                .iter()
                .any(|&id| model.clip(id).is_some_and(|c| !model.is_still(c)))
                || (view.selection.is_empty() && view.marked_range().is_some()),
        );
        enable("to-playhead", selected || title_sel);
        // With nothing selected these move the red line instead.
        for name in [
            "nudge-left",
            "nudge-right",
            "nudge-left-big",
            "nudge-right-big",
        ] {
            enable(name, has);
        }
        enable("delete-range", view.marked_range().is_some());
        enable("undo", model.can_undo());
        enable("redo", model.can_redo());
        self.update_effect_actions();
    }

    /// Click picks a clip and the rest of its group; Ctrl+click adds or
    /// removes them; Alt+click picks one clip on its own, even in a group.
    fn on_click(&self, x: f64, y: f64, ctrl: bool, alt: bool) {
        let hit = tv::hit(&self.inner.model.borrow(), &self.inner.view.borrow(), x, y);
        match hit {
            Hit::Ruler(t) => {
                self.seek(t);
                return;
            }
            Hit::Title(id) => {
                self.select_title(id);
                self.set_status(&format!(
                    "Title {} selected. Delete removes it. Drag it to change when it shows, \
                     drag its right edge to change how long, double-click it to change it.",
                    self.selected_title_name()
                ));
                return;
            }
            Hit::Clip(id) => {
                self.inner.view.borrow_mut().title_sel = None;
                self.inner.view.borrow_mut().box_sel = None;
                self.inner.box_area.queue_draw();
                let ids = if alt {
                    vec![id]
                } else {
                    self.inner.model.borrow().with_groups(&[id])
                };
                let mut view = self.inner.view.borrow_mut();
                view.gap = None;
                if ctrl {
                    if view.selection.contains(&id) {
                        view.selection.retain(|s| !ids.contains(s));
                    } else {
                        for i in ids {
                            if !view.selection.contains(&i) {
                                view.selection.push(i);
                            }
                        }
                    }
                } else {
                    view.selection = ids;
                }
            }
            Hit::Empty(lane, t) => {
                let gap = self.inner.model.borrow().gap_at(lane, t);
                {
                    let mut view = self.inner.view.borrow_mut();
                    view.selection.clear();
                    view.title_sel = None;
                    view.gap = gap.map(|(a, b)| (lane, a, b));
                }
                if gap.is_some() {
                    self.set_status("Empty space selected. Press Delete to close it up.");
                }
            }
            Hit::Nothing => {
                let mut view = self.inner.view.borrow_mut();
                view.selection.clear();
                view.title_sel = None;
                view.gap = None;
            }
        }
        self.update_actions();
        self.inner.box_area.queue_draw();
        self.inner.area.queue_draw();
    }

    // ----- Playback -----

    fn toggle_play(&self) {
        let inner = &self.inner;
        if inner.model.borrow().is_empty() {
            return;
        }
        // The preview is still restarting after an edit: just change what
        // happens when it is ready.
        if let Some((t, play)) = inner.pending.get() {
            if play {
                let _ = inner.pipeline.set_state(gst::State::Paused);
            }
            inner.pending.set(Some((t, !play)));
            self.set_playing(!play);
            return;
        }
        if inner.playing.get() {
            let _ = inner.pipeline.set_state(gst::State::Paused);
            self.set_playing(false);
        } else {
            // At the end? Start again from the beginning.
            let dur = inner.model.borrow().duration();
            if inner.view.borrow().playhead + 100_000_000 >= dur {
                self.seek(0);
            }
            if inner.pipeline.set_state(gst::State::Playing).is_ok() {
                self.set_playing(true);
                self.keep_playhead_visible();
            }
        }
    }

    fn set_playing(&self, playing: bool) {
        let inner = &self.inner;
        inner.playing.set(playing);
        engine::PLAYBACK_BUSY.store(playing, std::sync::atomic::Ordering::Relaxed);
        let (icon, tip) = if playing {
            ("media-playback-pause-symbolic", "Pause (Space)")
        } else {
            ("media-playback-start-symbolic", "Play (Space)")
        };
        inner.play_button.set_icon_name(icon);
        inner.play_button.set_tooltip_text(Some(tip));
    }

    fn seek(&self, to: Ns) {
        let inner = &self.inner;
        let to = to.min(inner.model.borrow().duration());
        inner.view.borrow_mut().playhead = to;
        if let Some((_, play)) = inner.pending.get() {
            // Still restarting after an edit: go there once it is ready.
            inner.pending.set(Some((to, play)));
        } else if inner.started.get() {
            if inner.settling.get() || self.preview_busy() {
                if !inner.settling.get() {
                    self.start_settling();
                }
                // The preview is still busy with the last seek or edit (after
                // a speed change this can take a moment). A seek now can fail
                // without a word, and playback would then carry on from the
                // old place. Go there as soon as it is ready instead.
                inner.pending.set(Some((to, inner.playing.get())));
            } else {
                self.start_settling();
                let sought = inner.pipeline.seek_simple(
                    gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
                    gst::ClockTime::from_nseconds(to),
                );
                if sought.is_err() {
                    // The preview refused: restart it, then go there.
                    eprintln!("vidcut: seek refused; restarting the preview");
                    inner.pending.set(Some((to, inner.playing.get())));
                    let _ = inner.pipeline.set_state(gst::State::Ready);
                    let _ = inner.pipeline.set_state(gst::State::Paused);
                }
            }
        }
        self.show_time();
        self.keep_playhead_visible();
        inner.area.queue_draw();
    }

    /// The preview is getting ready; it says so with ASYNC_DONE. If that
    /// never comes (for example after a playback error), stop waiting after
    /// 2 seconds.
    fn start_settling(&self) {
        self.settle_within(4);
    }

    /// Whether the preview is still working on its next picture.
    fn preview_busy(&self) -> bool {
        let (result, _, _) = self.inner.pipeline.state(gst::ClockTime::ZERO);
        matches!(result, Ok(gst::StateChangeSuccess::Async))
    }

    /// See `start_settling`; `waits` is how many times more to wait another
    /// 2 seconds while the preview is still busy.
    fn settle_within(&self, waits: u32) {
        let inner = &self.inner;
        inner.settling.set(true);
        let n = inner.settle_count.get() + 1;
        inner.settle_count.set(n);
        let w = self.weak();
        glib::timeout_add_local_once(Duration::from_secs(2), move || {
            if let Some(this) = Self::from_weak(&w)
                && this.inner.settle_count.get() == n
                && this.inner.settling.get()
            {
                if this.preview_busy() && waits > 0 {
                    // Slow, but getting there.
                    this.settle_within(waits - 1);
                } else {
                    this.settled();
                }
            }
        });
    }

    /// The preview is ready: apply any edit that was waiting.
    fn settled(&self) {
        self.inner.settling.set(false);
        if self.inner.resync.get() {
            self.after_edit();
        } else {
            // Never heard back (see start_settling): still go where the red line is.
            self.go_to_pending();
        }
    }

    /// The preview is ready: go to the place (and play, if asked) that was
    /// waiting for it.
    fn go_to_pending(&self) {
        let inner = &self.inner;
        let Some((t, play)) = inner.pending.take() else {
            return;
        };
        // Even when it is there already: the picture may be from before an edit.
        self.seek(t);
        if play {
            let _ = inner.pipeline.set_state(gst::State::Playing);
        }
        self.set_playing(play);
    }

    fn seek_end(&self) {
        let d = self.inner.model.borrow().duration();
        self.seek(d);
    }

    fn step(&self, seconds: f64) {
        let t = self.inner.view.borrow().playhead as f64 + seconds * SECOND as f64;
        self.seek(t.max(0.0) as Ns);
    }

    fn update_position(&self) {
        let inner = &self.inner;
        if !inner.started.get()
            || !inner.playing.get()
            || inner.scrub_from.get().is_some()
            || inner.pending.get().is_some()
        {
            return;
        }
        let Some(pos) = inner.pipeline.query_position::<gst::ClockTime>() else {
            return;
        };
        let pos = pos.nseconds().min(inner.model.borrow().duration());
        // Follow the red line, unless you scrolled away from it to look at
        // another part while it plays.
        let follow = self.playhead_in_view();
        let changed = {
            let mut view = inner.view.borrow_mut();
            let changed = view.playhead != pos;
            view.playhead = pos;
            changed
        };
        if changed {
            self.show_time();
            if follow {
                self.keep_playhead_visible();
            }
            inner.area.queue_draw();
        }
    }

    fn show_time(&self) {
        let inner = &self.inner;
        // Boxes shown on the picture depend on where the red line is.
        inner.box_area.queue_draw();
        let pos = inner.view.borrow().playhead;
        let dur = inner.model.borrow().duration();
        inner
            .time_label
            .set_label(&format!("{} / {}", format_time(pos), format_time(dur)));
        self.update_note();
    }

    fn on_bus_message(&self, msg: &gst::Message) {
        use gst::MessageView;
        match msg.view() {
            // Left over from before the last change: the preview is busy again.
            // Moving it now would fail and leave the picture black.
            MessageView::AsyncDone(_) if self.preview_busy() => {}
            MessageView::AsyncDone(_) => {
                self.inner.settling.set(false);
                self.go_to_pending();
                if !self.inner.settling.get() {
                    self.settled();
                }
            }
            MessageView::Eos(_) => {
                let _ = self.inner.pipeline.set_state(gst::State::Paused);
                self.set_playing(false);
                self.seek_end();
                self.full_screen_ended();
            }
            MessageView::Error(err) => {
                let _ = self.inner.pipeline.set_state(gst::State::Paused);
                self.set_playing(false);
                let detail = match err.debug() {
                    Some(d) => format!("{}\n\n{d}", err.error()),
                    None => err.error().to_string(),
                };
                self.show_error("Playback problem", &detail);
            }
            _ => {}
        }
    }

    // ----- Zoom and scrolling -----

    fn resize_timeline(&self) {
        let inner = &self.inner;
        let (width, height) = {
            let mut view = inner.view.borrow_mut();
            let model = inner.model.borrow();
            let page = inner.scroller.hadjustment().page_size();
            if page > 1.0 {
                view.visible_w = page;
            }
            // Overlapping titles make the Titles track higher.
            view.titles_h = tv::titles_height(&model);
            (
                view.content_width(model.duration()),
                tv::height(view.titles_h),
            )
        };
        inner.area.set_content_width(width);
        let shown = inner.view.borrow().visible_w;
        inner.scroll_bar.set_visible(width as f64 > shown);
        if inner.area.content_height() != height {
            inner.area.set_content_height(height);
            inner.scroller.set_min_content_height(height);
        }
    }

    fn zoom(&self, factor: f64) {
        {
            let mut view = self.inner.view.borrow_mut();
            view.pps = (view.pps * factor).clamp(tv::MIN_PPS, tv::MAX_PPS);
        }
        self.resize_timeline();
        self.center_on_playhead();
    }

    fn zoom_fit(&self) {
        {
            let inner = &self.inner;
            let page = inner.scroller.hadjustment().page_size();
            let mut view = inner.view.borrow_mut();
            if page > 1.0 {
                view.visible_w = page;
            } else {
                // Not laid out yet: use the window width.
                view.visible_w = inner.window.default_width() as f64;
            }
            let dur = inner.model.borrow().duration();
            view.zoom_to_fit(dur);
        }
        self.resize_timeline();
        self.inner.scroller.hadjustment().set_value(0.0);
        self.inner.area.queue_draw();
    }

    fn center_on_playhead(&self) {
        let inner = &self.inner;
        let (x, w) = {
            let view = inner.view.borrow();
            (view.x_of(view.playhead), view.visible_w)
        };
        // The new width may not be applied yet; idle lets layout run first.
        let hadj = inner.scroller.hadjustment();
        glib::idle_add_local_once(move || hadj.set_value((x - w / 2.0).max(0.0)));
        inner.area.queue_draw();
    }

    fn playhead_in_view(&self) -> bool {
        let inner = &self.inner;
        let view = inner.view.borrow();
        let hadj = inner.scroller.hadjustment();
        view.in_view(view.x_of(view.playhead), hadj.value(), hadj.page_size())
    }

    fn keep_playhead_visible(&self) {
        let inner = &self.inner;
        let x = {
            let view = inner.view.borrow();
            view.x_of(view.playhead)
        };
        let hadj = inner.scroller.hadjustment();
        let (left, width) = (hadj.value(), hadj.page_size());
        if width > 1.0 && (x < left + tv::LABEL_W || x > left + width - 30.0) {
            hadj.set_value((x - tv::LABEL_W - 40.0).max(0.0));
        }
    }

    // ----- Messages -----

    fn set_status(&self, text: &str) {
        self.inner.status.set_label(text);
    }

    /// Opens the Ko-fi page in the default web browser.
    fn open_donate_page(&self) {
        if let Err(e) =
            gio::AppInfo::launch_default_for_uri(DONATE_URL, None::<&gio::AppLaunchContext>)
        {
            self.show_error(
                "Could not open a web browser",
                &format!("{e}\n\nThe donate page is {DONATE_URL}"),
            );
        }
    }

    fn show_error(&self, title: &str, detail: &str) {
        eprintln!("vidcut: {title}: {detail}");
        gtk::AlertDialog::builder()
            .message(title)
            .detail(detail)
            .modal(true)
            .build()
            .show(Some(&self.inner.window));
    }
}

/// A menu entry that shows its key.
fn menu_item(label: &str, action: &str, accel: &str) -> gio::MenuItem {
    let item = gio::MenuItem::new(Some(label), Some(action));
    item.set_attribute_value("accel", Some(&accel.to_variant()));
    item
}

/// The drop-down menu for commands that have no button of their own.
/// It scrolls when it is taller than the window.
fn menu_button() -> gtk::MenuButton {
    let item = menu_item;
    let groups = gio::Menu::new();
    groups.append_item(&item(
        "Group selected clips",
        "vc.group-clips",
        "<Control>g",
    ));
    groups.append_item(&item(
        "Break up group",
        "vc.ungroup-clips",
        "<Control><Shift>g",
    ));
    let sound = gio::Menu::new();
    sound.append(Some("Use as volume reference"), Some("vc.volume-ref"));
    sound.append(Some("Match volume to reference"), Some("vc.match-volume"));
    sound.append_item(&item("Volume…", "vc.volume", "v"));
    sound.append(Some("Lower music under speech…"), Some("vc.under-speech"));
    let menu = gio::Menu::new();
    let look = gio::Menu::new();
    look.append_item(&item("Full screen preview", "vc.full-screen", "F11"));
    menu.append_section(Some("Preview"), &look);
    let titles = gio::Menu::new();
    titles.append_item(&item("Add title…", "vc.add-title", "t"));
    titles.append(Some("Change title…"), Some("vc.edit-title"));
    titles.append_item(&item("Delete title", "vc.delete-title", "Delete"));
    let shape = gio::Menu::new();
    shape.append_item(&item("Freeze frame", "vc.freeze", "h"));
    shape.append_item(&item("Zoom and crop…", "vc.crop", "z"));
    menu.append_section(Some("Picture"), &shape);
    menu.append_section(Some("Titles"), &titles);
    menu.append_section(Some("Fades and effects"), &effects_menu::menu_section());
    menu.append_section(Some("Groups"), &groups);
    menu.append_section(Some("Sound"), &sound);
    let boxes = gio::Menu::new();
    boxes.append_item(&item("Add cover box", "vc.add-box", "b"));
    boxes.append_item(&item("Cover and follow…", "vc.cover-follow", "c"));
    boxes.append_item(&item("Follow from here", "vc.box-follow", "<Shift>c"));
    boxes.append(Some("Box colour…"), Some("vc.box-colour"));
    boxes.append(Some("Round box / normal box"), Some("vc.box-round"));
    boxes.append(Some("Show box during marked range"), Some("vc.box-time"));
    boxes.append(Some("Hide box from here"), Some("vc.box-hide"));
    boxes.append(Some("Show box from here"), Some("vc.box-show"));
    boxes.append(Some("Stop box moving"), Some("vc.box-still"));
    boxes.append_item(&item("Delete box", "vc.delete-box", "Delete"));
    menu.append_section(Some("Cover boxes"), &boxes);
    let popover = gtk::PopoverMenu::from_model(Some(&menu));
    gtk::MenuButton::builder()
        .label("Menu")
        .always_show_arrow(true)
        .popover(&popover)
        .tooltip_text("More commands")
        .focusable(false)
        .build()
}

/// The Settings drop-down: program-wide settings and tools.
fn settings_button() -> gtk::MenuButton {
    let app = gio::Menu::new();
    app.append(Some("Check for updates…"), Some("vc.check-updates"));
    let menu = gio::Menu::new();
    menu.append_section(Some(&format!("VidCut {}", env!("CARGO_PKG_VERSION"))), &app);
    let popover = gtk::PopoverMenu::from_model(Some(&menu));
    gtk::MenuButton::builder()
        .label("Settings")
        .always_show_arrow(true)
        .popover(&popover)
        .tooltip_text("Settings and updates")
        .focusable(false)
        .build()
}

fn text_button(label: &str, action: &str, tip: &str) -> gtk::Button {
    gtk::Button::builder()
        .label(label)
        .action_name(action)
        .tooltip_text(tip)
        .focusable(false)
        .build()
}

fn icon_button(icon: &str, action: &str, tip: &str) -> gtk::Button {
    gtk::Button::builder()
        .icon_name(icon)
        .action_name(action)
        .tooltip_text(tip)
        .focusable(false)
        .build()
}

fn separator() -> gtk::Separator {
    let s = gtk::Separator::new(gtk::Orientation::Vertical);
    s.set_margin_start(4);
    s.set_margin_end(4);
    s
}

fn load_css() {
    thread_local!(static LOADED: Cell<bool> = const { Cell::new(false) });
    if LOADED.with(|l| l.replace(true)) {
        return;
    }
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(CSS);
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}
