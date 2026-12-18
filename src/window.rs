//! The main window: import button, video preview, play/pause, seek bar and clip list.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

use ges::prelude::*;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::project::{MediaKind, Project, format_time};

const CSS: &str = ".preview { background-color: black; }";

#[derive(Clone)]
pub struct VidCutWindow {
    inner: Rc<Inner>,
}

struct Inner {
    window: gtk::ApplicationWindow,
    project: Project,
    pipeline: ges::Pipeline,
    play_button: gtk::Button,
    scale: gtk::Scale,
    time_label: gtk::Label,
    clip_list: gtk::ListBox,
    playing: Cell<bool>,
    _bus_watch: std::cell::OnceCell<gst::bus::BusWatchGuard>,
}

impl VidCutWindow {
    pub fn new(app: &gtk::Application) -> Self {
        load_css();
        let project = Project::new();

        // Playback pipeline. The video goes to a GTK picture through gtk4paintablesink.
        let pipeline = ges::Pipeline::new();
        pipeline
            .set_timeline(project.timeline())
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

        // Header bar with the Import button.
        let import_button = gtk::Button::builder()
            .label("Import…")
            .tooltip_text("Add MP4 video or MP3 audio files (Ctrl+I)")
            .build();
        let header = gtk::HeaderBar::new();
        header.pack_start(&import_button);

        // Transport row: play/pause, seek bar, time.
        let play_button = gtk::Button::builder()
            .icon_name("media-playback-start-symbolic")
            .tooltip_text("Play")
            .sensitive(false)
            .build();
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.1);
        scale.set_hexpand(true);
        scale.set_draw_value(false);
        scale.set_sensitive(false);
        let time_label = gtk::Label::new(Some("0:00.0 / 0:00.0"));
        time_label.add_css_class("numeric");
        let transport = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        transport.set_margin_start(8);
        transport.set_margin_end(8);
        transport.append(&play_button);
        transport.append(&scale);
        transport.append(&time_label);

        // Clip list.
        let clip_list = gtk::ListBox::new();
        clip_list.set_selection_mode(gtk::SelectionMode::None);
        clip_list.set_placeholder(Some(
            &gtk::Label::builder()
                .label("Import an MP4 or MP3 file, or drop files here.")
                .margin_top(12)
                .margin_bottom(12)
                .css_classes(["dim-label"])
                .build(),
        ));
        let clip_scroll = gtk::ScrolledWindow::builder()
            .child(&clip_list)
            .min_content_height(140)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();

        let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
        content.set_margin_bottom(8);
        content.append(&picture);
        content.append(&transport);
        content.append(&clip_scroll);

        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("VidCut")
            .default_width(960)
            .default_height(720)
            .titlebar(&header)
            .child(&content)
            .build();

        let this = VidCutWindow {
            inner: Rc::new(Inner {
                window,
                project,
                pipeline,
                play_button,
                scale,
                time_label,
                clip_list,
                playing: Cell::new(false),
                _bus_watch: std::cell::OnceCell::new(),
            }),
        };

        this.connect_signals(&import_button);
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

    fn connect_signals(&self, import_button: &gtk::Button) {
        let inner = &self.inner;

        let w = self.weak();
        import_button.connect_clicked(move |_| {
            if let Some(this) = Self::from_weak(&w) {
                this.choose_files();
            }
        });

        let w = self.weak();
        inner.play_button.connect_clicked(move |_| {
            if let Some(this) = Self::from_weak(&w) {
                this.toggle_play();
            }
        });

        let w = self.weak();
        inner.scale.connect_change_value(move |_, _, value| {
            if let Some(this) = Self::from_weak(&w) {
                this.seek(gst::ClockTime::from_nseconds((value.max(0.0) * 1e9) as u64));
            }
            glib::Propagation::Proceed
        });

        // Keyboard shortcuts: Ctrl+I imports, Space plays/pauses.
        let actions = gio::SimpleActionGroup::new();
        let import = gio::SimpleAction::new("import", None);
        let w = self.weak();
        import.connect_activate(move |_, _| {
            if let Some(this) = Self::from_weak(&w) {
                this.choose_files();
            }
        });
        let play = gio::SimpleAction::new("play", None);
        let w = self.weak();
        play.connect_activate(move |_, _| {
            if let Some(this) = Self::from_weak(&w) {
                this.toggle_play();
            }
        });
        actions.add_action(&import);
        actions.add_action(&play);
        inner.window.insert_action_group("vc", Some(&actions));
        let shortcuts = gtk::ShortcutController::new();
        // Capture phase: the window sees the keys before a focused button
        // could swallow Space. The window has no text fields, so this is safe.
        shortcuts.set_propagation_phase(gtk::PropagationPhase::Capture);
        for (accel, action) in [("<Control>i", "vc.import"), ("space", "vc.play")] {
            shortcuts.add_shortcut(gtk::Shortcut::new(
                gtk::ShortcutTrigger::parse_string(accel),
                Some(gtk::NamedAction::new(action)),
            ));
        }
        inner.window.add_controller(shortcuts);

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
        let _ = inner._bus_watch.set(guard);

        // Refresh the seek bar and time ten times a second.
        let w = self.weak();
        glib::timeout_add_local(Duration::from_millis(100), move || {
            match Self::from_weak(&w) {
                Some(this) => {
                    this.update_position();
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            }
        });

        // The window owns this object until it closes; then playback stops and it is freed.
        let keep_alive = std::cell::RefCell::new(Some(self.clone()));
        inner.window.connect_close_request(move |_| {
            if let Some(this) = keep_alive.take() {
                let _ = this.inner.pipeline.set_state(gst::State::Null);
            }
            glib::Propagation::Proceed
        });
    }

    fn choose_files(&self) {
        let media = gtk::FileFilter::new();
        media.set_name(Some("Video and audio (MP4, MP3)"));
        for pattern in ["*.mp4", "*.MP4", "*.mp3", "*.MP3"] {
            media.add_pattern(pattern);
        }
        media.add_mime_type("video/mp4");
        media.add_mime_type("audio/mpeg");
        let all = gtk::FileFilter::new();
        all.set_name(Some("All files"));
        all.add_pattern("*");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&media);
        filters.append(&all);

        let dialog = gtk::FileDialog::builder()
            .title("Import video or audio")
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

    /// Adds files to the project, then shows the first frame.
    ///
    /// All files are added before the preview starts, because changing the
    /// timeline while the preview is still loading can stall it.
    pub fn import_files(&self, paths: &[PathBuf]) {
        let inner = &self.inner;
        let mut errors = Vec::new();
        for path in paths {
            if let Err(msg) = self.import_one(path) {
                errors.push(msg);
            }
        }
        if !errors.is_empty() {
            self.show_error("Could not import file", &errors.join("\n"));
        }
        if inner.project.is_empty() {
            return;
        }
        if !inner.playing.get() {
            let _ = inner.pipeline.set_state(gst::State::Paused);
        }
        inner.play_button.set_sensitive(true);
        inner.scale.set_sensitive(true);
        self.update_position();
    }

    /// Adds one file to the project and shows it in the clip list.
    fn import_one(&self, path: &Path) -> Result<(), String> {
        let inner = &self.inner;
        let clip = inner.project.import(path)?;

        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.set_margin_start(8);
        row.set_margin_end(8);
        row.set_margin_top(4);
        row.set_margin_bottom(4);
        let (icon, layer) = match clip.kind {
            MediaKind::Video => ("video-x-generic", "Video"),
            MediaKind::Audio => ("audio-x-generic", "Audio"),
        };
        row.append(&gtk::Image::from_icon_name(icon));
        let name = clip
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let name_label = gtk::Label::builder()
            .label(&name)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build();
        row.append(&name_label);
        let info = gtk::Label::new(Some(&format!(
            "{layer} track · starts {} · length {}",
            format_time(clip.start),
            format_time(clip.duration)
        )));
        info.add_css_class("dim-label");
        info.add_css_class("numeric");
        row.append(&info);
        inner.clip_list.append(&row);
        Ok(())
    }

    fn toggle_play(&self) {
        let inner = &self.inner;
        if inner.project.is_empty() {
            return;
        }
        if inner.playing.get() {
            let _ = inner.pipeline.set_state(gst::State::Paused);
            self.set_playing(false);
        } else {
            // At the end? Start again from the beginning.
            let pos = inner.pipeline.query_position::<gst::ClockTime>();
            let dur = inner.project.duration();
            if pos.is_some_and(|p| p + gst::ClockTime::from_mseconds(100) >= dur) {
                self.seek(gst::ClockTime::ZERO);
            }
            if inner.pipeline.set_state(gst::State::Playing).is_ok() {
                self.set_playing(true);
            }
        }
    }

    fn set_playing(&self, playing: bool) {
        let inner = &self.inner;
        inner.playing.set(playing);
        let (icon, tip) = if playing {
            ("media-playback-pause-symbolic", "Pause")
        } else {
            ("media-playback-start-symbolic", "Play")
        };
        inner.play_button.set_icon_name(icon);
        inner.play_button.set_tooltip_text(Some(tip));
    }

    fn seek(&self, to: gst::ClockTime) {
        let _ = self
            .inner
            .pipeline
            .seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE, to);
    }

    fn update_position(&self) {
        let inner = &self.inner;
        let dur = inner.project.duration();
        let pos = inner
            .pipeline
            .query_position::<gst::ClockTime>()
            .unwrap_or(gst::ClockTime::ZERO)
            .min(dur);
        let dur_s = dur.nseconds() as f64 / 1e9;
        if dur_s > 0.0 {
            inner.scale.set_range(0.0, dur_s);
        }
        inner.scale.set_value(pos.nseconds() as f64 / 1e9);
        inner
            .time_label
            .set_label(&format!("{} / {}", format_time(pos), format_time(dur)));
    }

    fn on_bus_message(&self, msg: &gst::Message) {
        use gst::MessageView;
        match msg.view() {
            MessageView::Eos(_) => {
                let _ = self.inner.pipeline.set_state(gst::State::Paused);
                self.set_playing(false);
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
